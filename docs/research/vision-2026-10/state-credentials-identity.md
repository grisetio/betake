# State of the field: credentials, identity and payments for agents

Date: 2026-10-29. Evidence and recommendations, not requirements.

Part of the vision-2026-10 series. This is a discovery sweep. It corrects and extends [credentials](https://github.com/grisetio/live-web/pull/225), [working with the user](https://github.com/grisetio/live-web/pull/223) and the [synthesis](https://github.com/grisetio/live-web/pull/228), whose authors had no web search and filled competitor claims from June 2026 memory.

## Question

What has shipped since June 2026 in password managers for agents, passkeys, agent identity, agent payments and one-time codes? Does the synthesis plan duplicate something live-web should integrate with instead? The plan is a broker secret store with origin binding, a live-web-owned passkey per site through Firefox's virtual authenticator, and broker-owned approvals.

## Answer in brief

- **The plan is still right, and nothing on the market replaces it.** The industry converged on the synthesis's shape: the agent asks, a person approves on a surface the agent cannot drive, and a trusted component fills. But every shipped product is closed to a local, Firefox-based, open tool like live-web.
- **1Password for Agents is out of reach.** It is a partner preview: Chromium only, US Individual and Family accounts only, no passkeys. It needs an OAuth client in a 1Password Business account, an HTTPS redirect that is not localhost, and a signed partner agreement with a security review. The fill is done by 1Password's own extension inside the agent's browser.
- **Nobody offers agents a passkey.** 1Password excludes passkeys from agent fills. The FIDO Alliance's Agentic Authentication working group, chartered 2026-04-28, has published no specification. Path B, a live-web passkey per site, is still the only route to a silent, phishing-proof sign-in. Its standards outlook is better than in June: WebAuthn Level 3 became a W3C Recommendation on 2026-08-25.
- **Firefox lags on the passkey features sites now use.** It has not implemented conditional create or the Signals API (bugs open). So live-web cannot enrol a passkey silently after a password sign-in, and it will not learn when a site deletes its passkey.
- **Approval lifetimes now have precedent.** 1Password approves once per login and the grant lasts 30 days. dots, Claude in Chrome and Gemini all leave password changes, purchases and other one-way actions with the person. Microsoft retires its own SMS delivery for Entra sign-in on 2027-02-01. That shrinks SMS-only accounts and grows passkey-only first contact.
- **Banks are pushing back.** On 2026-10-22, Axios reported that US banks detect unvetted agents inside customer accounts and are blocking them and rewriting their terms. Financial sites deserve their own default in D2 and D5.

## Method and limits

- **Searches.** 33 live-web private searches, each with dates in the query. At 19:44 UTC both search engines reported a cooldown after a block or challenge. Following the brief, no search engine was queried again. After that, discovery used the HN Algolia, GitHub, IETF datatracker and Bugzilla APIs, and direct fetches of primary pages through `live-web fetch --private`.
- **A breach of the brief.** Nine 1Password developer pages and `llms.txt` were read with plain `curl` from their Markdown URLs before I noticed the rule. They are documentation pages, not APIs. Their content agrees with the support page and Browserbase's documentation, which were fetched through live-web.
- **Dates and sources.** Every claim below is dated. Primary sources are vendor pages, specifications, changelogs and repositories. Claims backed only by press or blogs are marked *secondary*.
- **What was not touched.** No #102 target or bot-protection vendor page was loaded. No handoff was used, no signed-in session, and nothing under the user's profile.
- **Not settled today.** EU PSD3 and PSR status, Chrome DBSC on macOS, Safari WebAuthn on localhost, whether ChatGPT agent signs its requests, and the per-OS items in #225. Each needed a search engine after the cooldown.

## 1. What changed since June 2026, newest first

| Date | Change | Why it matters here | Source |
| --- | --- | --- | --- |
| 2026-10-29 | Web Bot Auth's WG draft reaches `-01`. It defines the `Signature-Agent` header, a JWKS key directory and its well-known URI | The declared lane (#222, D5) now has a WG document to build against; still pre-RFC | [datatracker](https://datatracker.ietf.org/doc/draft-ietf-webbotauth-httpsig-protocol/) |
| 2026-10-29 | 1Password publishes its support article for agents. 1Password needs its app 8.12.42+ on the same device as the agent app. It fills username, password and TOTP only. Passkeys, sign-in providers and shared vaults are excluded. An approved item may be reused for **30 days**. Partners must sign "an agreement to uphold shared security principles" and pass a security review | Sets the precedent for how long an approval lasts. Rules out integration without a partnership | [support.1password.com](https://support.1password.com/1password-for-agents/) |
| 2026-10-27 | Firefox 159 ships with no WebAuthn change | — | [release notes](https://www.firefox.com/en-US/firefox/159.0/releasenotes/) |
| 2026-10-22 | **1Password for Agents launches.** Available today: Muse (Meta), SpaceXSI Grok Bot, Town and Instinct. Claude Duet, ChatGPT Work and dots are "coming soon". Browserbase, Browser Use, KERNEL, Perplexity and others are listed as partners | See §3 | [press release](https://1password.com/press/2026/october/1password-for-agents-trust-layer-personal-ai-agents), [blog](https://1password.com/blog/1password-for-ai-agents), [product page](https://1password.com/personal-ai-agent-integrations) |
| 2026-10-22 | 1Password's partner documentation is public, as a "partner preview". Each person connects once through OAuth 2.0 with PKCE and gets an integration key. Each task creates an access request for one to five logins, approved in the 1Password app. The approval prompt closes after 2 minutes. The 1Password extension's service worker fills over CDP. Supported: Chromium builds only, US Individual and Family accounts, logins only. A redirect URI must be HTTPS, and `http://localhost` is rejected. Only Business accounts can register OAuth clients. A connection lasts about 90 days | The architecture matches Path A, but the fill belongs to the vendor's extension, not the broker | [partners](https://www.1password.dev/agentic-autofill/partners), [connect](https://www.1password.dev/agentic-autofill/partners/connect), [fill](https://www.1password.dev/agentic-autofill/partners/fill), [approval](https://www.1password.dev/agentic-autofill/partners/approval), [Browserbase docs](https://docs.browserbase.com/integrations/1password/agentic-autofill) |
| 2026-10-22 | Axios: major US banks detect unauthorized third-party agents inside customer accounts, some "attempting to take actions that appear to be independent of user instructions". Banks are blocking them and rewriting their terms. Chase tells customers not to share credentials (via TechCrunch) | Risk to the user's bank accounts if live-web signs in to them. Bears on D2 and D5 | [Axios](https://www.axios.com/2026/10/22/ai-agents-banks-unauthorized-accounts-access), [TechCrunch](https://techcrunch.com/2026/10/22/1password-launches-a-way-for-ai-agents-to-log-in-on-your-behalf-without-seeing-your-password/) |
| 2026-10-21 | Stripe Treasury for agents. Agents check balances, pay invoices and move funds, and the business chooses when money movement needs human approval | Another "standing rule plus human approval for money" precedent | [Stripe](https://stripe.com/newsroom/news/treasury-for-agents) |
| 2026-10-20 | Visa, BILL and Billtrust run a live B2B pilot. A BILL agent registered through Visa's Trusted Agent Protocol and Agentic Directory pays supplier portals with tokenized credentials. TAP authentication "can satisfy the site protections historically provided by CAPTCHA" without an agent login | The first live use of TAP as a bot-protection bypass for registered agents. live-web is not a registered agent | [Visa](https://usa.visa.com/about-visa/newsroom/press-releases.releaseId.22856.html) |
| 2026-10-13 | Firefox 158 shows WebAuthn conditional UI on `autocomplete="webauthn"` alone | Minor | [release notes](https://www.firefox.com/en-US/firefox/158.0/releasenotes/) |
| 2026-09-30 | Individual draft "Credential Broker for Agents (CB4A)": brokered, short-lived proxy credentials for **APIs**, with tiered approvals | Same pattern applied to API keys, not web sign-in | [datatracker](https://datatracker.ietf.org/doc/draft-hartman-credential-broker-4-agents/) |
| 2026-09-29 | OpenAI launches dots. Each dot has its own cloud computer and browser. "For signing into supported websites, dots can use saved passwords without exposing them to the model". Changing a password "always stay[s] with you" | Cloud-hosted; no local integration point | [OpenAI](https://openai.com/index/introducing-dots/) |
| 2026-09-29 | Sign in with ChatGPT is extended so that Plus and Pro plan usage can be spent in partner apps. Beta since 2026-07-31 (*secondary*) | It signs people in to apps, not agents in to sites. Not relevant to live-web's credential path | [terms](https://openai.com/policies/sign-in-with-chatgpt-terms/); [The New Stack](https://thenewstack.io/sign-in-with-chatgpt/) |
| 2026-09-01 | Web Bot Auth WG adopts `draft-ietf-webbotauth-httpsig-protocol-00` | As above | [datatracker](https://datatracker.ietf.org/wg/webbotauth/documents/) |
| 2026-09-01 | Microsoft Entra makes passkeys the default. Users enabled for SMS or voice are auto-enabled for passkeys and nudged to register. From **2027-02-01**, Microsoft stops delivering SMS and voice for most users, and anyone left with only SMS must register a passkey at sign-in. That prompt cannot be skipped. Global Administrators and external users follow on 2027-07-01 | Passkey-only first contact will be common on work accounts. That widens the gap that #208, a USB key, or hybrid would fill | [Microsoft Learn](https://learn.microsoft.com/en-us/entra/identity/authentication/concept-sms-voice-retirement), [blog 2026-07-13](https://www.microsoft.com/en-us/security/blog/2026/07/13/microsoft-entra-id-security-updates-passkeys-are-the-default-authentication-method-in-entra-id/) |
| 2026-08-25 | **WebAuthn Level 3 is a W3C Recommendation.** It adds conditional create, the Signals API, Related Origin Requests, client hints and compound attestation. Level 4 work covers immediate UI mode and Credential Manager Trust Group keys | Conditional create lets a site add a passkey right after a password sign-in. Signals let a site tell the credential manager that a passkey was deleted | [W3C](https://www.w3.org/news/2026/web-authentication-an-api-for-accessing-public-key-credentials-level-3-is-now-a-w3c-recommendation/), [Cappalli](https://blog.timcappalli.me/p/webauthn-3/) |
| 2026-08-25 | ChatGPT Work can use login-required sites. The person types credentials in a takeover window with screenshots disabled (*secondary*) | Same as live-web's #92 handoff | [anothernews.io](https://anothernews.io/news/chatgpt-agent-login/) |
| 2026-08-09 | ChatGPT Atlas stops working. OpenAI's help page now says Atlas "has been retired" | Removes Atlas from competitor tables | [OpenAI Help](https://help.openai.com/en/articles/20001371-chatgpt-atlas-retirement); announced 2026-07-09 ([TechCrunch](https://techcrunch.com/2026/07/09/openai-is-shutting-down-atlas-but-its-ai-browser-ambitions-are-still-growing/)) |
| 2026-08 | Unit 42's "Pass-ta-key" and SpecterOps' "pass-the-passkey" (Black Hat USA 2026): with malware already on the machine, synced passkey keys can be recovered or verification bypassed in Chrome on Windows (*secondary*) | Confirms #225's residual risk: same-user malware defeats software-held keys, including live-web's | [The Hacker News](https://thehackernews.com/2026/08/new-passkey-attacks-can-recover-synced.html), [SpecterOps repo](https://github.com/SpecterOps/pass-the-passkey) |
| 2026-07-30 | Gemini Spark is connected to Chrome on the user's own computer. It signs in with saved passwords and hands back control at payment or sensitive steps. US, AI Pro and Ultra (*secondary*) | Google's help page (primary) confirms sign-in "with your permission" through Google Password Manager and Sign in with Google, and "You're responsible for Gemini's actions … like purchases" | [Chrome Help](https://support.google.com/chrome/answer/16821166?hl=en&co=GENIE.Platform%3DDesktop); [pasqualepillitteri.it](https://pasqualepillitteri.it/en/news/9232/gemini-spark-chrome-auto-browse-passwords) |
| 2026-07-28 | MCP 2026-07-28 deprecates Dynamic Client Registration in favour of Client ID Metadata Documents. It requires `iss` validation (RFC 9207) and binds client credentials to their issuer | Irrelevant to live-web's CLI. Relevant only if live-web ever ships an MCP server with OAuth | [changelog](https://modelcontextprotocol.io/specification/2026-07-28/changelog) |
| 2026-07-28 | 1Password Credential Broker enters public preview, for workloads such as GitHub Actions rather than browsers | Not a browser-fill product | [1Password](https://1password.com/blog/1password-credential-broker-public-preview) |
| 2026-07-23 | Firefox 155 lets WebDriver check whether a credential ID is stored in the virtual authenticator | Small help for the lend-and-remove sequence | [bug 1976492](https://bugzilla.mozilla.org/show_bug.cgi?id=1976492) |
| 2026-07 | A Claude integration with 1Password is reported (WSJ headline via HN, and Engadget, both *secondary*; not fetched). On 2026-10-22, Claude Duet's 1Password integration is still "coming soon" | — | [WSJ](https://www.wsj.com/tech/ai/1password-for-claude-ai-agents-password-manager-111a7a8a); [1Password blog](https://1password.com/blog/1password-for-ai-agents) |
| 2026-06-16 | Firefox 152 supports WebAuthn Related Origin Requests | Pinned Camoufox 156 has it | [release notes](https://www.firefox.com/en-US/firefox/152.0/releasenotes/) |
| 2026-06-10 | Visa embeds its network in ChatGPT, so linked Visa cards can pay at any Visa merchant, with spending limits and approval steps. OpenAI retired Instant Checkout, built on ACP, in March 2026 (AP) | ACP's flagship consumer deployment is gone. Card-network rails now go through registered agent platforms | [AP News](https://apnews.com/article/visa-chatgpt-openai-shopping-mastercard-d769dec86344cb4977c98789e8ec492f) |
| 2026-06-08 | Apple's iOS 27 Passwords app changes weak or compromised passwords itself, through Safari and Apple Intelligence (*secondary*) | Apple ships its own agent. It offers no third-party agent API | [MacRumors](https://www.macrumors.com/2026/06/08/apple-passwords-can-now-automatically-fix-passwords-with-agentic-ai/) |

The earlier reports also missed these items from before June:

- **2026-05-21, Proton Pass AI access tokens.** Scoped, time-limited, audited sharing of selected vault items with agents ([Proton](https://proton.me/blog/pass-access-tokens)).
- **2026-04-28, FIDO Alliance agentic work.** The Agentic Authentication and Payments working groups were formed. Google donated AP2 and Mastercard contributed Verifiable Intent ([FIDO](https://fidoalliance.org/fido-alliance-agentic-ai/)).
- **2026-04-28, AP2 v0.2.0.** The repository has had no push since 2026-06-17 (GitHub API).

### Agent payments: state on 2026-10-29

| Rail | State | Fit for live-web |
| --- | --- | --- |
| Visa Intelligent Commerce | Agent platforms enrol a card through Visa Token Service. Visa then requires a **device-bound Visa Payment Passkey** on the consumer's device, with attestation, before a purchase instruction can be created ([developer docs](https://developer.visa.com/docs/visa-intelligent-commerce)) | Needs a registered agent enabler. live-web's virtual authenticator (attestation `none`, test AAGUID) could not be that passkey |
| Visa Trusted Agent Protocol | Live B2B pilot (2026-10-20). The repository is unchanged since 2025-10-28 | Registered agents only |
| ACP (OpenAI, Stripe) | Spec repository active until 2026-07-18, and Meta signed its CLA. Instant Checkout retired in March 2026 (AP) | Merchant-integration protocol, not usable from a browser agent |
| AP2 | Moved to FIDO's Payments working group, 2026-04-28 | Its Trusted Surface and mandate concepts remain the model for D2 |
| Mastercard | "Agent Pay for Machines" headline on 2026-10-20 (press list only). Verifiable Intent went to FIDO | Not checked further |
| PayPal | Press list shows nothing agentic since June. A Muse checkout partnership was reported on 2026-09-22 (*secondary*, X post) | — |
| Stripe Treasury for agents | Business finances through MCP, with human approval for money movement | API-side, not browser |

For live-web, paying stays what a person does at a merchant's own checkout: the card on file, then 3-D Secure or SCA on the person's device. None of these rails gives a local browser agent a better path. The synthesis's default, "the user makes the last click" (#223 idea 8, D2), stands.

## 2. Corrections

| Report | Claim | True now | Source |
| --- | --- | --- | --- |
| #225 | 1Password for Agents partners "Meta Muse, Claude, ChatGPT Work, Grok Bot and Town now or soon" | Available today: Muse, Grok Bot, Town and Instinct. Claude Duet, ChatGPT Work and dots are coming soon. The support page says it "currently supports Muse" | product page, blog, support page (above) |
| #225 | "There is no public SDK; builders join a waitlist" | The partner documentation is public: OAuth with PKCE, an extension API over CDP, and an SDK developer preview. Partnership still needs a Business-account OAuth client, a non-localhost HTTPS redirect, a signed agreement and a security review | 1password.dev partner pages |
| #225 | How often approval is asked "may vary by integration" | One approval per login per task, valid 30 days. A connection lasts about 90 days. Configurable lifetimes are "planned" | approval, keys-and-tokens pages |
| #225 idea 5, #221 idea 4 | Filling "may need the extension in the browser". "1Password fills from outside the page" is unverified | The 1Password extension fills and submits inside the agent's browser, called over CDP. Only Chromium is supported; "other browser engines" are not, so Camoufox is excluded. Agentic Mode hides its interface, but it is still an extension acting on the page | fill, partners pages |
| #225 | OpenAI ChatGPT agent and Atlas: takeover mode (unverified) | Atlas retired (stop date 2026-08-09). ChatGPT Work uses takeover with screenshots off for sign-in (*secondary*, 2026-08-25). dots use saved passwords without exposing them to the model (2026-09-29). Their 1Password integration is coming soon | OpenAI Help, OpenAI dots |
| #225 | Claude in Chrome: site permissions, confirmation, blocked categories (unverified) | Auto mode with a separate safety check before each action, or Permissions Mode per site. "Purchases, financial actions, and other one-way doors wait for you". Claude Cowork now has its own built-in browser | [claude.com](https://claude.com/claude-in-chrome), fetched 2026-10-29 |
| #223 | "Claude in Chrome forbids purchases outright rather than confirming them" | Purchases now wait for the person; they are not forbidden | same |
| #225 | Chrome auto browse signs in with Google Password Manager when allowed; asks before purchases (unverified) | Confirmed for sign-in, which also covers Sign in with Google. Google's help page puts responsibility for purchases on the user. Gemini Spark uses it from 2026-07-30 (*secondary*) | Chrome Help |
| #225 | Perplexity Comet (unverified) | Not settled. Perplexity is listed as a coming-soon 1Password partner | 1Password blog |
| #225 | Web Bot Auth "active (chartered 2025-10)" | First WG draft adopted 2026-09-01; `-01` on 2026-10-29 | datatracker |
| #225 | AP2 (repo 2025-05), ACP (2025-09), Visa TAP (2025-10) "move payment authority into signed mandates" | AP2 is now a FIDO input (v0.2.0, 2026-04-28). OpenAI retired ACP's Instant Checkout in March 2026. TAP is in a live B2B pilot. Visa's consumer path requires a device-bound Visa Payment Passkey | FIDO, AP, Visa |
| #223 | AP2 `agent_authorization.md` "last changed 2026-04-28" | Still true. The repository's last push was 2026-06-17, and the work continues in FIDO's Payments working group | GitHub API, FIDO |
| #225 | "No product lets the agent own a passkey" | Still true on everything checked. 1Password excludes passkeys from agent fills. FIDO's agentic working group has published nothing | support.1password.com, FIDO |
| #225 | 1Password CLI returns the current code for an item (unverified) | Confirmed: the CLI reference has "Get an item's one-time password" | [CLI reference](https://www.1password.dev/cli/reference/management-commands/item) |
| #225 | Bitwarden Agent Access: latest release v0.11.0 (2026-03-21), pushed 2026-10-27 | Correct, but the last commit on `main` was 2026-08-20 and it remains an "early preview". Activity has slowed since May | GitHub API |
| #221 | Axios's text unverified | Fetched: banks detect "unauthorized third-party AI agents" and are blocking them and rewriting their terms | Axios |
| #220, #223 | Atlas behaviour unverified; "whether ChatGPT Atlas still ships under that name" | Atlas is retired | OpenAI Help |
| #225 | Firefox extensions do passkeys by replacing `navigator.credentials` (unverified) | Not settled. It matters less now, because 1Password's agent path excludes both Firefox and passkeys | — |
| #226 | Whether ChatGPT agent still signs its requests | Not settled (search cooldown) | — |
| #225, #223 | DBSC on macOS; TCC keying of Nix binaries; KDE Connect; Phone Link; Windows Hello routing; Safari WebAuthn on localhost | Not settled | — |

## 3. What this changes

### The central question: integrate or build?

| Plan element | What exists to integrate with | Verdict |
| --- | --- | --- |
| Broker secret store, origin-bound fill, taint redaction | 1Password for Agents: Chromium-only, partner-gated, vendor-filled. Bitwarden Agent Access: an open protocol, but slowing. Proton Pass tokens. The local `op` and `bw` CLIs | **Build.** Keep the vault as a pluggable source behind a handle. Nothing available fills into Camoufox, and every product except the CLIs needs a partnership or a hosted backend. |
| Passkey per site through the virtual authenticator | None. 1Password excludes passkeys; FIDO has no specification | **Build**, as in D6. Re-check FIDO's Agentic Authentication output before a public release. A future standard may give relying parties a way to tell an agent from its user, which would make an undeclared live-web passkey stand out. |
| Broker-owned approvals | The 1Password app approves only its own fills. Harness approvals are untrusted (#223) | **Build**, as in D2. 1Password's 30-day grant per login is a usable default for "approved once per site". |

Integration becomes worth a second look only if all three hold:

1. live-web has switched to Chromium.
2. 1Password accepts an open-source local client as a partner.
3. The user accepts a hosted HTTPS callback page that hands the integration key to the local broker.

Even then, 1Password's extension fills, not the broker, so the broker's origin check would become a check after the fill rather than before it. Keep the store interface able to delegate a fill and then verify the destination, as the Browserbase example does.

### Effect on ranking

- **Rank 1, the secret store, stays first and gets stronger.** Every vendor shipped the same separation in the last four months, so it is now the floor, not a differentiator. Each product is closed to live-web, so live-web must build its own.
- **Rank 6, broker-owned passkeys, is unchanged in rank, with three new facts:**
  - Firefox has not implemented conditional create ([bug 2050887](https://bugzilla.mozilla.org/show_bug.cgi?id=2050887)), so enrolment still goes through a site's security settings, as #225 planned.
  - Firefox has not implemented the Signals API ([bug 2039672](https://bugzilla.mozilla.org/show_bug.cgi?id=2039672)). The broker must treat a failed assertion as "credential removed at the site" and fall back to Path A.
  - Microsoft's move to passkey-only by default makes first contact on passkey-only accounts more common. That raises #208 (USB keys) and hybrid as the bridge, so consider lifting #208 a notch.
- **No path drops.** No new path enters the top ten.

### Effect on the user's decisions

| Decision | Change |
| --- | --- |
| D2, approvals | Add a precedent: 1Password approves per login for 30 days, and dots, Claude in Chrome and Gemini all keep one-way actions and password changes with the person. Recommend a **financial-site class** (banks, brokers, payment providers) that is excluded by default or asks every time. Banks now detect agents and rewrite their terms against them (Axios). |
| D4, default store | Keep the keychain default. Demote Bitwarden Agent Access from "option" to "later, if it revives", because of its activity since May. A cheaper bring-your-own-vault route is for the **broker**, never the agent, to call the user's installed `op` or `bw` CLI, gated by that vendor's own unlock prompt. This is an untested idea: check each vendor's terms and unlock behaviour first. |
| D5, disclosure | The Web Bot Auth WG draft gives the declared lane a stable target. Visa's TAP shows declared agents passing bot protection, for registered agents only. The recommendation (undisclosed by default, dogfood first) is unchanged. |
| D6, passkeys | Unchanged. Add the two Firefox gaps above to the consequence text. The UV claim on one approval per site matches the industry's approve-once-then-reuse pattern. |
| D7, codes | Unchanged. No product found reads SMS or email codes for an agent. 1Password fills TOTP, and everyone else hands the code step to the person. Microsoft's SMS retirement for Entra shrinks the SMS-only case over time. |
| D13, masks in images | Unchanged. 1Password's partners must keep the sign-in page out of the agent's view while it fills, which is the same need. |

### Cheap follow-ups

1. Before any release, read FIDO's Agentic Authentication output, or the Authenticate 2026 talks (2026-10-19 to 21). Look for an agent signal relying parties might check.
2. Run D4's CLI idea on a throwaway vault: does `op item get --otp` from the broker trigger the 1Password app's own approval, and for how long does it stay unlocked?
3. Re-run the unsettled rows when search is available: PSD3 and PSR status, DBSC on macOS, ChatGPT agent request signing, and Comet.

## 4. Queries run

All searches used `live-web search QUERY --private` (DuckDuckGo) and all fetches used `live-web fetch … --private`, except where marked.

**Searches, before the cooldown:**

- 1Password for AI agents October 2026
- 1Password for Agents developer API SDK partner integration
- 1Password "Agentic Autofill" how it works browser extension Browserbase
- 1Password Credential Broker public preview
- 1Password for Agents developer waitlist build integration agent key
- Bitwarden Agent Access aac release 2026
- Bitwarden agent October 2026
- Bitwarden Agent Access desktop app approval browser autofill agents
- Dashlane AI agents credentials 2026
- Proton Pass AI agent 2026
- Keeper Security AI agent credentials browser 2026
- Chrome auto browse Gemini sign in Google Password Manager agent 2026
- Google Password Manager agents passkeys Gemini September 2026
- Apple Passwords app AI agents iOS 27 macOS 27 credentials
- OpenAI retires ChatGPT Atlas browser 2026
- OpenAI dots agent launch 1Password sign in
- ChatGPT agent sign in takeover mode passwords October 2026
- FIDO Alliance AI agents passkeys delegation 2026
- FIDO Alliance agentic authentication working group October 2026
- delegated passkey agent WebAuthn proposal
- WebAuthn Level 3 W3C Recommendation 2026
- Firefox WebAuthn passkeys release notes 2026 conditional create signals
- Firefox 150 passkey
- sites requiring passkey only no password 2026 accounts passkey-only
- Microsoft accounts passwordless passkey default 2026 delete password
- IETF web bot auth working group draft 2026 status
- IETF agent identity OAuth AI agents draft October 2026
- OpenID Foundation AI identity management community group 2026 report agents
- "Sign in with ChatGPT" launch 2026

**Refused by the cooldown at 19:44 UTC:** Visa Intelligent Commerce Trusted Agent Protocol October 2026; Mastercard Agent Pay Verifiable Intent 2026 launch; Agentic Commerce Protocol Stripe OpenAI update September 2026; AP2 agent payments protocol FIDO 2026 version.

**HN Algolia** (stories since 2026-06-01): Visa agent; Mastercard agent; Agentic Commerce Protocol; AP2 payments; Stripe agent; PayPal agent; Skyfire; agent payments; PSD3; Payment Services Regulation; strong customer authentication agent; 1Password agents; passkey agent; Bitwarden agent; one-time code agent; 2FA agent browser; Device Bound Session Credentials; DBSC; Claude in Chrome; Comet Perplexity password; banks agentic activity accounts; Muse agent Chrome.

**APIs:**

- GitHub (`gh api`, `gh search`): bitwarden/agent-access (repository, releases, commits, README); agentic-commerce-protocol/agentic-commerce-protocol; google-agentic-commerce/AP2; visa/trusted-agent-protocol; mastercard/verifiable-intent (404); repositories and issues for "passkey agent".
- IETF datatracker: webbotauth documents; drafts with "agent" in the name changed since 2026-06-01; abstracts of `draft-hartman-credential-broker-4-agents`, `draft-ietf-webbotauth-httpsig-protocol` and `draft-klrc-aiagent-auth`.
- Bugzilla REST: Core :: DOM: Web Authentication bugs changed since 2026-06-01.

**Fetched pages:**

- 1Password: press release, blog post, blog index, product page, support article, developer home, CLI `item` reference. Partner pages read by `curl` (see Method): `connect`, `extension-api`, `supported-builds`, `partners`, `fill`, `faq`, `approval`, `keys-and-tokens`, and `llms.txt`.
- Browserbase: agentic-autofill docs and changelog.
- TechCrunch (1Password; Atlas listed only), metirai.com.
- Bitwarden 2026.10.0 release notes.
- Google Chrome Help (auto browse), pasqualepillitteri.it (Spark).
- OpenAI: Help (Atlas retirement), "Introducing dots".
- FIDO Alliance agentic AI page; Tim Cappalli's WebAuthn Level 3 post.
- Firefox release notes 151–159.
- MCP 2026-07-28 changelog.
- Stripe newsroom; AP News (Visa and ChatGPT); Visa press list, two Visa releases and the Visa Intelligent Commerce developer docs; Mastercard press list; PayPal newsroom.
- Microsoft Learn (SMS and voice retirement), Microsoft Security blog (2026-07-13).
- claude.com/claude-in-chrome; Axios (2026-10-22).
- European Parliament legislative train and Council press search returned only navigation, so PSD3 and PSR remain unsettled.
