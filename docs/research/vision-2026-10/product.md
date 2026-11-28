# live-web as an opinionated product for other people

Date: 2026-10-29. Evidence and recommendation, not requirements.

## Question

What does live-web need to become a product that people other than its author install and trust, without giving up the opinions that define it: headless, local-first, no page JS for agents, no captcha-solving services, and secrets that never reach the model? The user's principle is that the product should have the least friction that still produces the target behaviour.

## Method

- Read `AGENTS.md`, [`decisions.md`](../../decisions.md), the October reports in `docs/research/`, and the [October 2 competitor survey](https://github.com/grisetio/live-web/blob/f443773d262c758fb226b5c9b716cefdf79243d9/docs/research/competitor-survey-2026-10.md). Read live-web at `d54bf0a` for its install surface. Nothing under `src` changed.
- Web evidence was gathered on 2026-10-29 by direct fetches of named sources: vendor documentation and blogs, GitHub and its API, PyPI, the npm registry, the Homebrew API, Apple's developer-documentation JSON, Mozilla product-details and Bugzilla, IETF Datatracker and the Ninth Circuit's opinion PDF. Discovery used the Hacker News Algolia API. A single DuckDuckGo query met a bot challenge at the start and search engines were not used after that. No protected site was visited, nor were the user's broker and profile used.
- Four research subagents gathered most of the facts. The decision-critical ones were then checked against their primary sources: the Ninth Circuit's text, Homebrew 5.0's Gatekeeper deadline, Apple's passkey entitlement, Firefox's release history, the Camoufox README warning, live-web's licence and visibility, and package-name availability.
- Every claim gives its source and the source's date. Claims that could not be confirmed from a primary source are marked *unverified*.

## State of the art, 2026-10-29

### The market has split into five camps

| Camp | Examples, today | Who the site sees | Where the model and browser run | Relevance to live-web |
| --- | --- | --- | --- | --- |
| Vendor agent in the user's own browser | Claude in Chrome (paid plans; the side panel now runs as a Cowork session, auto-approve by default, [support page](https://support.claude.com/en/articles/12012173-getting-started-with-claude-in-chrome) updated the week of 2026-10-29); Gemini in Chrome "auto browse" (US AI Pro/Ultra, [Google](https://blog.google/products-and-platforms/products/chrome/gemini-3-auto-browse/) 2026-01-28); Perplexity Comet (free since 2025-10-03, [Wikipedia](https://en.wikipedia.org/wiki/Comet_(browser)), pricing *unverified*); Edge Copilot Mode; Opera Neon ($19.90 a month, [opera.com/neon](https://www.opera.com/neon)); Dia | The user, in their daily browser | Cloud model; headed browser on the user's screen | Same "as the user" promise. Each is locked to one model vendor and needs a visible browser. They carry measured prompt-injection risk: Anthropic reported 11.2% attack success with mitigations ([Anthropic](https://www.anthropic.com/news/claude-for-chrome)) |
| Vendor browser, retreating | ChatGPT Atlas was deprecated, with sunset targeted for 2026-08-09 ([The Verge](https://www.theverge.com/ai-artificial-intelligence/963654/openai-chatgpt-atlas-ai-browser-shut-down-sunset), 2026-07-10). It was replaced by ChatGPT Work's cloud headless Chrome, which hands sign-in to the user and runs JS against the DOM ([Willison](https://simonwillison.net/2026/Aug/30/understanding-chatgpt-work/), 2026-08-30). Arc stops on 2026-12-22 ([Thurrott](https://www.thurrott.com/cloud/343150/the-browser-company-retires-its-arc-browser-and-pushes-users-to-dia), 2026-10-22) | Atlas: the user. Work: a fresh cloud browser | Cloud | A whole new browser was a hard sell even for OpenAI. live-web should not ask people to change browsers |
| Cloud browser infrastructure | Browserbase/Stagehand (25.9k stars, MIT; Developer plan $20 a month, then $0.12 per browser-hour, [pricing](https://www.browserbase.com/pricing)); Browser Use (119.5k stars, MIT; $0.02 per hour, [pricing](https://browser-use.com/pricing)); Steel (sells CAPTCHA solves at $1–3 per 1k, [pricing](https://steel.dev/pricing)); Kernel (vault fill that never returns secrets, [docs](https://www.kernel.sh/docs/auth/overview)); Hyperbrowser; Anchor; Skyvern (AGPL) | A fresh cloud browser on a proxy IP | Cloud | They sell stealth, proxies and CAPTCHA solving by the hour. live-web refuses captcha-solving services and cloud egress. Browserbase is pushing signed agent identity ([Web Bot Auth explainer](https://www.browserbase.com/blog/what-is-web-bot-auth), 2026-09-29) |
| Local open tools | Chrome DevTools MCP (54.4k stars; usage statistics on by default); Vercel agent-browser (44.8k; reuses the Chrome profile, `eval`, confirm-actions); Playwright MCP (38.8k), whose README now steers coding agents to Playwright CLI plus skills; BrowserOS (claims 13k+ stars; "a free, open-source browser your agents drive with your logged-in accounts", MCP to Claude Code and Codex, [browseros.com](https://www.browseros.com)); camoufox-cli (357 stars, same engine as live-web); CloakBrowser (32.6k; binary gated by a licence key) | Usually the user's Chrome identity, or a new profile | Local | The crowded camp. All converge on CLI plus skill, with MCP kept as an option. None of those reviewed does per-site pacing, measured account risk, a one-tab handoff, or refuses page JS for agents |
| Credentials and governance for agents | 1Password for Agents, launched 2026-10-22: the agent asks, the user approves on their device, 1Password fills, and "the agent only sees that access is granted"; included in Individual and Family plans, partners listed, Claude Code, Codex and Pi not among them ([1Password](https://1password.com/personal-ai-agent-integrations)). Bitwarden Agent Access SDK ([blog](https://bitwarden.com/blog/how-bitwarden-helps-secure-agentic-ai-access-to-your-credentials/), 2026-06-05). Island, an enterprise browser, pitching itself "for AI agents" ([blog](https://www.island.io/blog), 2026-10-29); the $6.4B valuation headline of 2026-10-24 is *unverified* | n/a | n/a | "Secrets never reach the model" has become a mainstream claim. It is no longer a differentiator on its own |

Counterforce: US banks now detect agentic activity in customers' accounts, and Chase tells customers not to give credentials to agents (TechCrunch, 2026-10-22, citing Axios; Axios's text *unverified*).

### Where nobody stands

No product reviewed combines all of these:

- headless and in the background;
- local, with any model and any harness;
- the user's own persistent identity;
- account safety measured per site;
- one-tab handoff;
- no page JS for agents;
- secrets kept out of the model by construction.

BrowserOS is the closest. It is local, uses the user's logins, and connects Claude Code and Codex over MCP. But it is a headed Chromium browser the user runs as an application. Its pacing, handoff and JS stance are *unverified*. camoufox-cli shares live-web's engine but has none of the safety layer.

### Engine and update cadence

- Firefox moved to a two-week cadence from 155: 155 on 2026-09-01, 156 on 09-15, 157 on 09-29, 158 on 10-13 and 159 on 10-27 ([product-details](https://product-details.mozilla.org/1.0/firefox_history_major_releases.json)). The next release is due 2026-11-06 and the current ESR is 153.6.
- Camoufox published 12 builds in 60 days, all betas. The latest is v158.0-beta.40 (2026-10-19). It ships assets for macOS, Linux and Windows on arm64 and x86_64 ([releases](https://github.com/daijro/camoufox/releases)). Its base moved 152.0.4, then 156.0.1, then 158.0. The README still warns that it "may not be suitable for stable production use". It has one owner, and its sponsors are mostly proxy and scraping vendors.
- live-web pins 156.0.1-beta.36, three Firefox majors behind stable. For a browser that holds authenticated sessions, that lag is a security cost and a user-agent drift.
- The `camoufox` package (0.5.8, 2026-10-06) caps Playwright below 1.63, while Playwright is at 1.64.1 (2026-10-22). Playwright releases every 4–6 weeks ([PyPI](https://pypi.org/pypi/playwright/json)).

### Distribution on macOS

- **Notarisation** requires all of the following ([Apple](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution), accessed 2026-10-29). Membership costs $99 a year.
  - a Developer ID Application certificate;
  - the hardened runtime;
  - a secure timestamp;
  - no `get-task-allow`;
  - `notarytool` and stapling.
- **Firefox's hardened-runtime entitlements** are `allow-jit`, `disable-library-validation` for PKCS#11, and the device entitlements ([Mozilla](https://raw.githubusercontent.com/mozilla-firefox/firefox/main/security/mac/hardenedruntime/production/firefox.browser.xml)).
- **Camoufox's macOS builds are unsigned.** They are cross-compiled on Ubuntu runners, and the v158 zip has no `_CodeSignature`. When Gatekeeper blocks them, the maintainers' advice is to strip quarantine ([issue 480](https://github.com/daijro/camoufox/issues/480), closed 2026-07-17).
- **A runtime fetch avoids Gatekeeper.** `camoufox fetch` downloads with Python, which sets no quarantine attribute, so Gatekeeper never asks. That is why today's Nix deployment works. Each platform's zip is about 1.3 GB since the font bundle arrived in 2026-09.
- **Homebrew requires signed casks.** Homebrew 5.0 deprecated casks without code signing, and "will disable all Homebrew/homebrew-cask casks that fail Gatekeeper checks in September 2026" ([brew.sh](https://brew.sh/2025/11/12/homebrew-5.0.0/), 2025-11-12). Homebrew 6.0 requires users to trust third-party taps explicitly ([brew.sh](https://brew.sh/2026/06/11/homebrew-6.0.0/), 2026-06-11). A Python CLI with a service is a formula, which has no Gatekeeper check. No Camoufox formula or cask exists.
- **The passkey entitlement does not fit a headless broker.** `com.apple.developer.web-browser.public-key-credential` lets an app "make registration and assertion requests for passkeys and security keys for any relying party identifier" ([Apple](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.web-browser.public-key-credential), accessed 2026-10-29). The obstacles:
  - The Account Holder of an *organisation* account must request it.
  - The app must open on a URL field, search or bookmarks, and must navigate http(s) URLs directly.
  - Firefox's grant is tied to Mozilla's team ID.
  - A headless broker meets none of these criteria as written.
  - Even granted, a platform passkey is a native modal with Touch ID, which the user must answer in person. No precedent of a grant to an automation tool was found.
- **Other passkey routes:**
  - Hybrid (phone) passkeys in Firefox on macOS go through the same OS API. On Linux, Firefox has no hybrid transport ([bug 1543674](https://bugzilla.mozilla.org/show_bug.cgi?id=1543674), still open).
  - USB security keys work through authenticator-rs without an entitlement ([#208](https://github.com/grisetio/live-web/issues/208) tests this headless).
  - On Windows, Firefox delegates to the Windows WebAuthn API, which any app may call. Whether Camoufox's Windows build keeps that bridge is *unverified*.

### Agent integrations

- **Skills reach the most harnesses.** The Agent Skills client list has 46 entries, among them Claude Code, ChatGPT and Codex, Gemini CLI, Cursor, GitHub Copilot, VS Code, OpenCode and Pi ([agentskills](https://github.com/agentskills/agentskills), `docs/snippets/clients.jsx`, accessed 2026-10-29). live-web's skill, generated from its registry, already has the widest reach there is.
- **Plugins bundle skills, hooks and MCP.** Claude Code plugins add a third-party marketplace from any git repository ([docs](https://code.claude.com/docs/en/plugins-reference)). Codex "Agent Plugins" bundle skills, MCP and some hooks ([docs](https://developers.openai.com/plugins/build/plugins.md)). Pi installs packages from npm or git, and now has a native MCP client whose default `codemode` keeps tool schemas out of context ([Pi docs](https://github.com/earendil-works/pi), accessed 2026-10-29).
- **The two biggest harnesses block Unix sockets by default.** Claude Code's sandbox blocks them unless the socket path is allowlisted in user settings. On Linux it cannot filter by path at all ([docs](https://code.claude.com/docs/en/sandboxing)). Codex allows no Unix-socket destination until one is added ([config reference](https://learn.chatgpt.com/docs/config-file/config-reference.md)). live-web's CLI therefore fails out of the box in a sandboxed Claude Code or Codex session. Whether a harness-spawned stdio MCP server escapes this is *unverified*.
- **MCP 2026-07-28 is stateless.** Elicitation became an "input required, retry" round trip. Sampling, roots and logging are deprecated, and tasks moved to an extension ([changelog](https://modelcontextprotocol.io/specification/2026-07-28/changelog)).
  - URL-mode elicitation is now *the* sanctioned route for secrets. Servers "MUST NOT use form mode" for passwords, keys, tokens or payment credentials, and the secret is entered on a page the server serves ([spec](https://modelcontextprotocol.io/specification/2026-07-28/client/elicitation)). That is live-web's handoff design in protocol form.
  - Claude Code supports URL mode. Codex auto-rejects elicitation unless the user opts in.
- **Approvals through harness hooks are uneven.** Claude Code hooks can force a permission prompt per command. Codex has exec-policy rules. Pi has extension prompts. agent-browser denies a confirmation automatically when no terminal is attached.

### Law, terms and declared identity

- **Amazon v. Perplexity, Ninth Circuit, No. 26-1444, 2026-08-04** ([opinion](https://cdn.ca9.uscourts.gov/datastore/opinions/2026/08/04/26-1444.pdf), verified text). The court vacated the preliminary injunction against Comet.
  - The agent "is a tool, not a person for statutory purposes".
  - "It is the user who 'accesses' Amazon's computers, with the help of the Assistant."
  - The court left open whether a vendor's server-side control could change that on another record.
  - It noted that Amazon can still regulate access through its terms of service.
  - Amazon's grievance was that Comet sent no user agent declaring an AI agent.
  - The court distinguished *Power Ventures* (2016), where use continued after a cease-and-desist and an IP block. That remains the danger pattern.
- **Reading for live-web** (not legal advice): a user running their own local tool on their own accounts, with no vendor server in the loop, sits in the strongest position the opinion describes. Comet was weaker because its screenshots and next actions went through Perplexity's servers. Exposure that remains:
  - contract (terms of service) and account termination;
  - continuing after an explicit revocation.

  A hosted live-web would give up this footing.
- **Web Bot Auth is a working-group draft**, draft-ietf-webbotauth-httpsig-protocol-01, updated 2026-10-29 ([Datatracker](https://datatracker.ietf.org/group/webbotauth/)). Its privacy section says the protocol "is not suited" to identifiers associated with an individual human. Cloudflare's signed agents are platforms ([blog](https://blog.cloudflare.com/signed-agents/), 2025-08-28).
- **Cloudflare's agent blocking is a preset, not a default.** Since 2026-09-15, new domains whose sites carry ads get a recommended preset that blocks agent traffic on pages with ads ([blog](https://blog.cloudflare.com/accountable-mixed-use-ai-crawlers/), 2026-09-15). Its "Agent" category covers traffic that Cloudflare can classify. An undeclared Firefox falls under ordinary bot management, so a declared mode would make live-web blockable by a dashboard toggle. Verified status is now monitored continuously ([blog](https://blog.cloudflare.com/verified-bots-accountability/), 2026-10-16).
- **Licences**:
  - Camoufox is MPL-2.0, file-level copyleft: redistributing a build means pointing to its source.
  - Juggler's browser side is MPL-2.0 and the Playwright client is Apache-2.0.
  - Mozilla's trademark policy forbids calling a modified build "Firefox" ([policy](https://www.mozilla.org/en-US/foundation/trademarks/policy/)). Camoufox already rebrands.
  - uBlock Origin is GPL-3.0: fetch it pinned, do not bundle it.
  - Camoufox ships no Widevine, and its `media-codec-spoofing` patch reports MP4 as playable even without a decoder. That leaves DRM video, and possibly some codecs, below the human floor. This needs a runtime test.
  - fingerprint-chromium is BSD-3. Widevine cannot be redistributed in a Chromium switch either.

### Two facts about live-web itself

- **No licence, and private.** The repository has no licence file and `pyproject.toml` declares none. GitHub reports it as private, licence `null`, 0 stars. Nobody else may legally use it today.
- **It cannot run outside the author's deployment.** Installation requires four environment variables with no defaults, add-on paths, and a deployment that creates the user service ([`installation.py`](https://github.com/grisetio/betake/blob/pre-python-removal/src/betake/installation.py)). The handoff alert uses `osascript`. The device identity is a fixed Apple-Silicon Mac, which a Linux or Windows host would contradict in its fonts and TCP/TLS stack. The name `live-web` is free on PyPI and Homebrew, and taken on npm.

## Ideas, from wild to sober

Fit is rated against the vision and the opinions: ✔ fits, ~ partial, ✘ conflicts.

| # | Idea | What it would take | Risks | Fit |
| --- | --- | --- | --- | --- |
| 1 | **A federated site-health table.** Users opt in to share per-domain challenge rates, reviewed locally before each export. Everyone's pacing limits then start from community evidence rather than defaults | A schema of domain, classification and counts; a local review screen; signed submissions; a public dataset | Re-identification from rare domains; poisoning; it makes domains leave the machine, which needs explicit consent each time | ~ Matches "risky behaviour is measured before it's allowed", strains "nothing leaves the machine" |
| 2 | **Live-web as the user's agent identity provider.** A declared-agent mode that signs with Web Bot Auth under a project key, used only on sites that publish agent welcome policies | A project domain and key directory; signing at the network layer; per-site policy; a BotBase submission | The draft rejects per-person identifiers; a shared key is spoofable; it invites the dashboard block | ~ Matches "declared where the web admits it", which today is almost nowhere. Design it, do not build it |
| 3 | **A Windows-first passkey story.** The Windows WebAuthn API is open to any app, so Windows Hello passkeys may work in a headless handoff | Check that the Windows build keeps the bridge; a Windows device identity; a Windows alert | Little reach among the target users; signing cost (Authenticode) | ~ Real capability gain, wrong first platform |
| 4 | **A 1Password for Agents partnership.** live-web becomes a listed integration. 1Password fills into the headless tab after the user approves on their device | Join the partner programme; a fill path that never surfaces values; handoff UI as the fallback | Dependence on a vendor; does it fit "no page JS"? 1Password fills from outside the page *unverified* | ✔ "Secrets never reach the model", "approvals set once", "no sign-in interruptions" |
| 5 | **A signed menu-bar companion.** A Swift `MenuBarExtra` app showing broker status, sessions, cooldowns, handoffs and standing approvals. It registers the broker as a LaunchAgent through `SMAppService`, updates via Sparkle with EdDSA, and fetches Camoufox at runtime outside the bundle | Developer ID ($99 a year); notarising only the shell; a small local API for status and approvals | Swift code to maintain; a notarised app that launches an unsigned browser may look odd; still no passkey entitlement | ✔ "The user decides, the agent does the mechanics", least friction, trust signals |
| 6 | **A tested browser channel as the product's heartbeat.** Each Camoufox, `camoufox` and Playwright combination passes the deterministic suite and a target smoke before users receive it as a data update, with a rollback that keeps the profile | CI runners on macOS and Linux; a signed channel manifest; profile-compatibility checks | Camoufox's maintainer is a single point of failure; Firefox profiles do not downgrade safely (*unverified* for this pair) | ✔ Turns monthly detection churn into a weekly, boring update |
| 7 | **One-command install without Nix.** Publish to PyPI, install with `uv tool install live-web`, then run one setup step that: <ul><li>defaults every path through the platform's directories;</li><li>fetches the pinned browser and hash-pinned add-ons;</li><li>installs a launchd or systemd user service;</li><li>installs the skill or plugin into each harness it finds;</li><li>prints the one sandbox allowlist entry each harness needs</li></ul> | Defaults for the four environment variables; an add-on fetcher; service writers; harness detectors; a `doctor` command | Python and uv as prerequisites; a 1.3 GB browser download on first run | ✔ Least friction; Nix becomes one consumer among several |
| 8 | **A Claude Code plugin, Codex plugin and Pi package built from the same registry.** Each bundles the generated skill and an approval hook for risky verbs | Generate the manifests; host a marketplace in the repo | Plugin formats change month to month | ✔ Reaches the most agents with the least effort |
| 9 | **A thin stdio MCP proxy.** For SDK-embedded agents, possibly to escape sandbox socket blocks, and to offer URL-mode elicitation for handoffs and approvals | An MCP server mapping registry verbs to socket calls; benchmark parity with the CLI | Two surfaces to keep equal; tool-schema cost where tool search is off | ✔ if measured, which `decisions.md` already requires |
| 10 | **Telemetry-free support.** <ul><li>A local `doctor` bundle, reduced to fixed classes and domains, that the user reads before attaching it to an issue;</li><li>no crash reporting by default;</li><li>an issue template that asks for the bundle</li></ul> | Redaction built on the journal's existing domain-only records | Domains in a bundle are still sensitive; show them and let the user strike lines | ✔ "Nothing leaves without the user's say" |
| 11 | **A licence and a public repository.** | Choose a licence (see questions); add `LICENSE`; make the repository public; add an MPL notice and source pointer for Camoufox to `UPSTREAM.md` | Once public, it cannot be taken back | ✔ The precondition for everything else |
| 12 | **State the opinions in one place.** A README that leads with the promise and the refusals, each refusal with its reason and its cost, for example: <ul><li>"no page JS: you lose some speed, you gain unobservability and injection resistance";</li><li>"no CAPTCHA farms: some puzzles come to you";</li><li>"never evades a block aimed at you"</li></ul> | Rewrite the README; link it to `decisions.md` | Promising more than measurements show; detection outcomes must stay per-target claims | ✔ The product's identity |

Rejected rather than listed:

- **A hosted live-web.** It gives up the Ninth Circuit's "user is the accessor" footing and the local-first promise.
- **Bundling a notarised Camoufox.** It means re-signing someone else's beta every five days.
- **A homebrew-core cask.** It needs a signed app.
- **Shipping Linux first.** That waits on a device identity per host OS.
- **Captcha-solving partners.** The opinions exclude them.

## Most promising paths

### 1. "Two minutes to a signed-in agent": ideas 11, 7, 8 and 10, macOS first

Reasons:

- The two real blockers are the missing licence and the hard dependency on Nix. Neither is technical risk.
- The runtime fetch already sidesteps Gatekeeper, and PyPI sidesteps Homebrew's signing rule. The minimum viable install is therefore `uv tool install` plus one setup step. A Homebrew formula in a tap can come later as a thin wrapper.
- The skill is already the broadest surface there is, and plugins add one-step installs in Claude Code and Codex.
- The first thing other people will hit is the sandbox socket block, which the author's Pi setup never sees. Setup must detect each harness and name the exact allowlist entry or install path.
- The vision's "after the first contact with a site, no interruptions for sign-in" belongs in first-run. Setup should offer to sign in to the user's own top sites through the handoff page, one after another, before any agent needs them.

### 2. A tested browser channel, with the menu-bar companion as its face: ideas 6 then 5

Reasons:

- Firefox now ships every two weeks and Camoufox every five days or so. The pinned build is three majors behind. Holding sessions on a stale browser is the largest unmanaged risk to "without risking them".
- The hard part of being this product is keeping engine, driver and detection behaviour current and proven. A channel that runs the deterministic suite first makes that a routine that users receive rather than redo.
- That routine is also the only honest thing to charge for, if anything is charged. The Obsidian model fits: a free local app, with paid convenience such as signed builds, a tested update channel, and supporter tiers. No hosted browser.
- The menu-bar app earns its $99 a year through its job: status, approvals set once, handoff alerts that work on Linux, and updates. It does not buy passkeys, because the entitlement cannot be obtained for a headless broker and platform passkeys need a person at Touch ID anyway.

## Experiments that would settle them cheaply

| # | Experiment | Settles | Cost |
| --- | --- | --- | --- |
| E1 | In a fresh macOS user account with no Nix, install from a local wheel with uv. Measure time to the first successful `read`, manual steps and settings edits, with Claude Code (sandbox on), Codex (default) and Pi | Whether path 1's two-minute target is real, and what setup must automate | Half a day, after the environment defaults land |
| E2 | Run the same task through the CLI skill and through a minimal stdio MCP proxy inside the Claude Code and Codex sandboxes, with no allowlist | Whether MCP avoids the socket block, which decides whether idea 9 is needed for reach | Half a day; uses the benchmark harness |
| E3 | Channel dry run: move the pin to 158.0-beta.40, run the deterministic suite, then reopen a 158-touched throwaway profile with 156 | Effort per channel step, and whether rollback can keep the profile | One day |
| E4 | On a loopback fixture in pinned headless Camoufox, play an H.264/AAC MP4, an Opus/WebM, and a Clear Key EME stream | Whether audio and video sit at the human floor apart from DRM | Two hours |
| E5 | Dogfood from the README alone: a subagent in a clean container or VM, given only the README, installs and completes a read and a handoff | Whether the opinions and the install read clearly to a newcomer | Half a day; reuses the agent-dogfood method |
| E6 | Run Camoufox's Linux arm64 build headless in a VM, run the deterministic suite, and compare the device fixture's TCP/TLS and font signals with the Mac identity | How much a Linux release costs: whether a per-OS identity is required | One day, no protected targets |
| E7 | Finish [#208](https://github.com/grisetio/live-web/issues/208) (a USB key through handoff) | The passkey answer that needs no entitlement | Already scoped |

## Open questions for the user

1. **Licence.** Permissive (MIT or Apache-2.0), which maximises adoption and harness bundling, or copyleft (MPL-2.0, matching Camoufox, or AGPL), which keeps forks open? Should the repository become public now or after path 1?
2. **The first other user.** Is it a developer on macOS with Claude Code, Codex or Pi, which makes CLI plus plugins enough, or someone who never opens a terminal, which makes the menu-bar app first-class?
3. **Apple.** Will you hold an Apple Developer membership, and as an individual or an organisation? It matters for notarising a companion app, not for passkeys.
4. **Disclosure.** Is "undisclosed by default, never evading a block aimed at you" the public stance? Should a cease-and-desist or an account-level block from a site stop live-web for that site permanently, unless the user overrides it, given that *Power Ventures* is the danger pattern?
5. **Money.** None, sponsorship, or a paid tested channel and signed builds? Any choice still excludes hosting.
6. **Platforms.** Is Linux in scope for the first public release, given that it needs its own device identity? Is Windows deferred?
7. **Credentials.** Should live-web pursue 1Password's partner programme? Or should the handoff page stay the only way secrets enter, which keeps the dependency count at zero?
8. **Nix.** Should `nix-hosts` keep the reference deployment and consume the same setup defaults as everyone else, so there is one install path to test?

## Limits

- The facts are a snapshot from one day. Plugin formats, MCP client support and detection policies change monthly.
- Unverified claims:
  - funding and valuations of the infrastructure companies, Island's valuation and Comet's pricing;
  - the agent features of Dia and Edge;
  - Chrome DevTools MCP's `autoConnect`;
  - whether Homebrew actually disabled unsigned casks after September 2026;
  - whether stdio MCP children are sandboxed;
  - Camoufox's Windows WebAuthn bridge and its media decoders;
  - Pi's elicitation support.
- No install, signing, notarisation or playback was performed. The experiments above are the way to settle them.
- The legal reading is a summary of public sources, not legal advice.
