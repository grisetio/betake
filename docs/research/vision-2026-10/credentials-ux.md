# Credentials and secrets, designed from the user's experience

Date: 2026-10-29. Evidence and recommendations, not requirements.

Issues: [#92](https://github.com/grisetio/live-web/issues/92) (handoff, shipped), [#208](https://github.com/grisetio/live-web/issues/208) (USB security keys), [#217](https://github.com/grisetio/live-web/issues/217) (reopening a handoff)

## Question

How should live-web sign in as the user, pass 2FA, use passkeys and keep sessions, so that the user is asked once per site and then left alone, while no secret ever reaches the model or an API endpoint? The vision fixes the target: "anything a person can do in their browser, their agent can do for them, as them, unnoticed, without risking them, and needing them only for decisions that are really theirs." The user's principle fixes the bar: the least friction that produces the target behaviour.

## Answer in brief

- **Passkeys are the best path, not the worst.** In unmodified pinned Camoufox, a virtual authenticator added through Firefox's built-in Marionette server registered a passkey in 8 ms and signed in with it in 4 ms. That was headless, on a loopback fixture, with no prompt and no window. The private key exported from one profile signed in from a fresh profile. live-web can therefore hold its own passkey per site, outside the browser, and lend it to the browser only for a ceremony it approved. Once enrolled, a site never needs the user again for sign-in, and WebAuthn's own origin binding makes the credential unphishable by prompt injection.
- **Passwords and codes are filled by the broker, never by the agent.** The agent asks to sign in. The broker fills by handle, and only into a top-level document whose origin matches the one the secret is bound to. TOTP seeds in the vault make 2FA silent. Emailed codes are read by the broker, not the model, and SMS and push stay with the person.
- **Do not import cookies from other browsers.** An imported session appears on a different device with no sign-in event, which is exactly what session-theft defences look for. Chrome's Device Bound Session Credentials make Google sessions non-portable anyway. Sign in once as a new device instead.
- **The user is interrupted at most once per site and once per approval class**, plus residual push approvals, SMS codes, puzzles and "unusual activity" checks, which no software can answer for them.

## Conditions

| Item | Identifier |
| --- | --- |
| live-web | `d54bf0a` (read only; no `src` change) |
| Camoufox | pinned `156.0.1-beta.36`, `/nix/store/g67jjhnqapmazldrp70my3c2z41nb0jx-…`, ad-hoc signed, no entitlements |
| Playwright / camoufox | 1.62.0 / 0.5.8 |
| Host | macOS 26.5 (25F71), Apple M4 Pro |
| Targets | loopback fixtures only (`http://localhost:<port>`). Throwaway user names, no real credentials, no sign-in anywhere. The user's broker, socket and profile were not used |
| Web sources | Fetched directly on 2026-10-29: vendor pages, GitHub (`gh api`), developer.apple.com doc JSON, IETF datatracker API, mozilla-central sources. One search-engine query met a bot challenge and was abandoned. No search engine was used after that |

Three helper research passes stopped early on a rate limit. Their downloaded sources were used. The rows marked **unverified** come from earlier knowledge, at the latest June 2026, and were not re-checked today.

## State of the art, October 2026

### Agent products

| Product | How sign-in works | Source, date |
| --- | --- | --- |
| 1Password for Agents | The agent holds "a unique digital key" to identify itself. The person sees which credential the agent wants and why, and approves on their own device. 1Password fills the password or one-time code straight into the form, and the agent "only sees that access is granted". How often approval is asked "may vary by integration". It works through partner integrations: Meta Muse, Claude, ChatGPT Work, Grok Bot and Town now or soon, and Browserbase, Browser Use, KERNEL and Perplexity "coming soon". There is no public SDK; builders join a waitlist | [blog](https://1password.com/blog/1password-for-ai-agents), 2026-10-22; [product page](https://1password.com/personal-ai-agent-integrations), fetched 2026-10-29 |
| 1Password universal sign-in | The extension fills multi-step logins, submits forms, enters one-time codes, signs in with passkeys and picks social providers, in Chrome, Edge, Firefox and Safari. 1Password describes it as "the layer underneath" agent sign-in | [blog](https://1password.com/blog/introducing-universal-sign-in), fetched 2026-10-29 |
| Bitwarden Agent Access | An open protocol, CLI (`aac`) and Rust SDK with Python and WASM bindings, Apache-2.0. A Noise-encrypted tunnel connects a remote client to a credential provider: the `bw` CLI, or a built-in example provider. The client pairs once with a token, then requests by domain or item ID and receives username, password, TOTP and URI. Early preview; the latest release is v0.11.0 (2026-03-21) and the repository was pushed 2026-10-27 | [bitwarden/agent-access](https://github.com/bitwarden/agent-access) |
| Bitwarden MCP server | Exposes vault operations to the model as MCP tools. This is the pattern live-web must avoid | [bitwarden/mcp-server](https://github.com/bitwarden/mcp-server), created 2025-05-23 |
| Local credential brokers | `mcp-warden` (2026-10-25): "secrets stay in your OS keychain and never enter the agent's context", through scoped presets. OneCLI (2026-03): a sandboxed agent harness with a credential gateway. Both inject secrets into API calls, not into web pages | [ermoluk/mcp-warden](https://github.com/ermoluk/mcp-warden), [onecli/onecli](https://github.com/onecli/onecli) |
| OpenAI ChatGPT agent and Atlas | Takeover mode for sign-in, in which the model does not see what the person types. The agent asks before consequential actions and offers a logged-out mode. **Unverified** today | OpenAI, 2025-07 and 2025-10 |
| Anthropic Claude in Chrome | Site-level permissions, confirmation before high-risk actions, and some categories of sites blocked; Anthropic published prompt-injection attack rates. A Claude/1Password integration followed in July 2026. **Unverified** today beyond the 1Password page above | Anthropic, 2025-08 onward |
| Google Chrome auto browse (Gemini) | Reported to sign in with Google Password Manager when the user allows it, and to ask before purchases and posts. **Unverified** today | Google, 2026 |
| Perplexity Comet | Brave's 2025 research showed indirect prompt injection steering the agent to read a one-time code from the user's mail and post it out. That attack is the reason live-web's code path never shows a code to the model. **Unverified** today | Brave, 2025-08 |
| Agent identity and payments | The IETF Web Bot Auth working group is active (chartered 2025-10) for signed agent requests. AP2 (Google, repository 2025-05), ACP (OpenAI and Stripe, 2025-09) and Visa's Trusted Agent Protocol (2025-10) move payment authority into signed mandates rather than shared card numbers | [datatracker](https://datatracker.ietf.org/group/webbotauth/); GitHub repositories, checked 2026-10-29 |

The industry has converged on the shape the vision wants: **the agent asks, a person approves on a channel the agent cannot drive, and a trusted component fills.** It has not converged on how often approval is asked, and no product lets the agent own a passkey.

### Passkeys and WebAuthn

| Fact | Evidence |
| --- | --- |
| Firefox uses macOS platform passkeys only with `com.apple.developer.web-browser.public-key-credential`. Without it, the service is never created | `MacOSWebAuthnService.mm` (mozilla-central, fetched 2026-10-29) checks the entitlement with `SecTaskCopyValueForEntitlement` and logs "platform passkey APIs will not be available". This confirms the spike's hypothesis |
| Apple grants that entitlement only to apps that act as the user's web browser. The app must declare http/https, offer a URL field, search or bookmarks on launch, and render the destination unaltered. The Account Holder applies through a form, Apple reviews it, and the entitlement arrives as a managed capability | [Entitlement page](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.web-browser.public-key-credential), macOS 13.3+ |
| `security.webauth.webauthn_enable_softtoken` routes every request to virtual authenticators, and turns off USB tokens | `StaticPrefList.yaml`; measured below |
| `security.webauthn.always_allow_direct_attestation` skips the direct-attestation consent prompt | `StaticPrefList.yaml` |
| Firefox's virtual authenticators all use one fixed AAGUID, `68e100a5-0b47-9104-b854-97a9ba510638`. Firefox does not zero it under `attestation: "none"`, because it treats an AAGUID as "make/model", not as identifying | `authenticator-rs` `test_token.rs`, `authrs_bridge/src/lib.rs`; measured below |
| Marionette exposes `WebAuthn:AddVirtualAuthenticator`, `AddCredential`, `GetCredentials`, `RemoveCredential` and `SetUserVerified`. The pinned build ships them | `omni.ja!chrome/remote/content/marionette/driver.sys.mjs` |
| Playwright 1.61 (2026-06-15) added `context.credentials`, a virtual authenticator for all browsers. 1.62 saves its credentials in storage state and 1.64 added `signCount`. It works by **replacing `navigator.credentials.create/get` with a page script and a binding** | [release notes](https://github.com/microsoft/playwright/releases/tag/v1.61.0); `server/credentials.ts`, `webAuthn.ts` |
| Pinned Camoufox refuses unsigned add-ons that use experiment APIs ("Extension is invalid"), although `extensions.experiments.enabled` is true and signing is not required. The cause was not isolated | Measured below |
| Apple's AuthenticationServices offers `ASOneTimeCodeCredential` (macOS 15+), with which a credential provider *supplies* codes. No public API *reads* the codes macOS autofills from Messages or Mail | developer.apple.com doc JSON, fetched 2026-10-29 |

### Codes and local data

| Fact | Evidence |
| --- | --- |
| `~/Library/Messages`, `~/Library/Mail`, and the Notification Center store in `group.com.apple.usernoted` cannot be listed by an ordinary process. Reading SMS or Mail codes from disk needs Full Disk Access | Directory listing only, no contents read, on macOS 26.5 |
| Full Disk Access is per binary. live-web's Nix-store path changes on every update, so the grant would likely have to be repeated. **Unverified**: how TCC keys an ad-hoc-signed Nix binary across updates | — |
| Bitwarden `aac` returns the `totp` field with the credential. 1Password's CLI returns the current code for an item. The broker can compute or receive codes and type them | Agent Access README; 1Password CLI (**unverified** today) |
| Push approvals (Duo, Microsoft number matching, Google prompts) live on the person's phone. No local path answers them | — |

### Sessions

| Fact | Evidence |
| --- | --- |
| Device Bound Session Credentials reached public availability on Windows in Chrome 146, with macOS "in an upcoming Chrome release". Sessions are bound to a TPM or Secure Enclave key, and short-lived cookies are reissued only on proof of possession, so exported cookies "quickly expire and become useless" | [Google security blog](https://security.googleblog.com/2026/04/protecting-cookies-with-device-bound.html), 2026-04 |
| Chrome's app-bound encryption on Windows (Chrome 127, 2024-07) stops other apps from decrypting Chrome cookies | [Google security blog](https://security.googleblog.com/2024/07/improving-security-of-chrome-cookies-on.html), 2024-07 |
| Firefox's Chrome migrator imports passwords (after a Keychain prompt on macOS), bookmarks, history, form data, payment methods and extensions. It **does not import cookies**. Its Safari migrator imports bookmarks, history and other data, but no passwords or cookies | `ChromeProfileMigrator.mjs`, `SafariProfileMigrator.mjs` (mozilla-central, fetched 2026-10-29) |
| Safari's "Export Browsing Data to File" writes an unencrypted zip of bookmarks, history, extensions, credit cards and passwords. Cookies are not in it | [Apple support](https://support.apple.com/guide/safari/export-browsing-data-ibrwebf10132/26/mac/26), fetched 2026-10-29 |

## Experiment: an authenticator live-web owns, in unmodified Camoufox

**Method.** A loopback fixture on `http://localhost` called `navigator.credentials.create()` (ES256 or RS256, `residentKey` and `userVerification` preferred or required) and `.get()`, both from a real click. Each run used a fresh temporary profile and live-web's headless launch through camoufox `launch_options`, with `security.webauthn.enable_macos_passkeys` off. The harness read results from the DOM in Playwright's isolated world, and a CoreGraphics poll watched for new on-screen windows. The virtual authenticator was added by connecting to the browser's own Marionette server (`-marionette`, a random loopback port) and sending `WebDriver:NewSession` and `WebAuthn:AddVirtualAuthenticator` (CTAP2, internal transport, resident key, user verification, consenting, verified).

| Run | Result |
| --- | --- |
| Default prefs (spike baseline) | Pending until the page timeout, then `NotAllowedError` (15.0 s). No window |
| Soft token on, no authenticator | `NotAllowedError` after 1–11 ms. Requests fail fast instead of hanging |
| Experiment add-on calling `nsIWebAuthnService` | Refused at install: "Extension is invalid" |
| **Marionette virtual authenticator, `attestation: "none"`** | **Register OK in 8 ms; sign-in OK in 4 ms.** Attachment `platform`, transport `internal`, flags UP+UV+AT, attestation format `none`, AAGUID `68e100a5…0638`. No window appeared. The page saw `navigator.webdriver` false and `isUserVerifyingPlatformAuthenticatorAvailable()` true |
| Same with `userVerification` and `residentKey` required | Register and sign-in OK; discoverable sign-in found the credential |
| **Credential exported with `GetCredentials`, imported into a fresh profile and browser with `AddCredential`** | **Sign-in OK in 9 ms, with the same credential ID and user handle.** The sign counter continued from the imported value (2 → 3) |
| `attestation: "direct"` | The credential is created on the authenticator, but the promise stays pending. The direct-attestation consent prompt is drawn in browser chrome, which headless never shows. `always_allow_direct_attestation` would release it, but it would also send the test token's attestation statement |

**What this means:**

1. live-web can own a passkey per site with no engine patch, no page script and no prompt. The keys can live in live-web's secret store (Keychain on macOS) and be lent to the browser in memory.
2. A virtual authenticator answers every origin at once, so it must not stay installed. The broker should add the authenticator and **only that site's credential** just before a ceremony it approved, then remove them. With the soft token on and no authenticator installed, any other WebAuthn request fails at once, where today's build hangs.
3. **Exposed to sites:** the fixed AAGUID identifies the authenticator as Firefox's virtual test token to any relying party that checks it, and attestation must stay `none`.
4. **Untested:** what else `-marionette` changes for pages. Marionette applies its "recommended preferences" when it starts unless `remote.prefs.recommended` is false, and the port accepts any local client without authentication. A device-probe diff with and without Marionette, and a check that the authenticator survives closing the Marionette session, come before any adoption.
5. **After the Chromium switch,** CDP's `WebAuthn` domain provides the same thing without Marionette.
6. **Rejected: Playwright's `context.credentials`.** Pages can observe its replaced `navigator.credentials` and its binding, which breaks "nothing of live-web visible to pages".

## Threat model

| Actor | What it wants | Control | Residual |
| --- | --- | --- | --- |
| Prompt injection in page content | Make the agent type the bank password on `evil.com`, or read a code from the mailbox and post it | The agent never holds a secret, so it has nothing to type. The broker fills only into a top-level document whose origin matches the handle's bound origin, after punycode normalisation, checking before every chunk it types and refusing cross-origin frames. Codes go only to the origin of the pending sign-in that asked for them. Passkeys are bound to the RP ID by WebAuthn itself | The agent can still be steered to misuse a session it already has. Approvals for payments, messages and new sign-ins cover the damaging cases |
| Malicious page | Take another site's secret; use WebAuthn to probe the user | Origin binding. While idle, the authenticator is absent, so `get()` fails fast for every site. During a ceremony, only the approved site's credential is present | The page sees a fast `NotAllowedError` where a person who cancels would take seconds (minor, measurable) |
| Model provider | See secrets | Nothing secret enters the agent's context. Received page data already blanks secret-looking fields. Fields the broker filled are tainted: their value is redacted from snapshots, reports and `look` images even if the page later shows it as text, for example after the agent clicks "show password" | Secrets a site displays itself (new API keys, recovery codes) reach the model like any page text. A per-site "do not look" rule is possible but not designed here |
| Compromised agent or harness | Pull secrets out; sign in to new sites; pay | No command returns a secret, and upload already refuses live-web's own state. New sites, payments, messages and passkey enrolment need approvals that only the user grants, through broker-owned UI the agent cannot drive | It can abuse sessions it already has within the approved classes |
| Another local process, same user | Read the vault, the profile or the keys; drive the browser | Secrets sit in the OS store (Keychain), whose ACL names live-web's binary. The Marionette port is random, loopback-only and open only for the ceremony | Same-user malware can read the profile's cookies today and can attach to the browser. `docs/decisions.md` already excludes a hostile local process from what sessions protect against. Only hardware-bound keys would change that, and the WebAuthn virtual authenticator needs the raw key in browser memory |

## Ideas, from wild to sober

| # | Idea | What it would take | Risks | Fit |
| --- | --- | --- | --- | --- |
| 1 | **live-web as the user's passkey provider everywhere.** A macOS credential-provider extension serves live-web's passkeys to the user's Safari and Chrome too, so the person and the agent share one passkey per site; CXP export moves them | Signed app, `ASCredentialProviderViewController`, Developer ID | Large surface, macOS-only, puts live-web in the user's daily sign-in path | Wild. It inverts the product: a password manager with an agent, not an agent with a vault |
| 2 | **Signed browser with Apple's passkey entitlement**, so the agent uses the user's own iCloud passkeys | A browser build live-web signs under its own account holder's Developer ID. It must meet Apple's "is a web browser" criteria, which a headless broker does not meet. Not Camoufox, by the engine decision | Every sign-in raises the system sheet and Touch ID on screen, which is not silent. Apple review. Per-distributor entitlement | Gives parity with the user's devices, but costs friction on every sign-in. Reject for silent sign-in; maybe later for first contact |
| 3 | **Phone-as-authenticator (hybrid)**, with the viewer drawing the QR code | Juggler does not expose the QR data, so this needs browser-chrome access or the Chromium switch | Bluetooth proximity, and the person's phone in every first sign-in | Medium. Only worth it for sites that offer nothing else |
| 4 | **Password-manager extension (1Password, Bitwarden) inside Camoufox** | Install the extension in the profile, unlock headlessly, and draw its menus in the viewer | Firefox extensions do passkeys by replacing `navigator.credentials` in the page (**unverified** today), which pages can see. The popup UI is not rendered headless. Vendor unlock prompts. Every page loads its content scripts | Poor. It brings the vendor's UX, not live-web's, and adds page-visible code |
| 5 | **Partner integration with 1Password for Agents** | Join the waitlist; live-web becomes "an agent" whose key 1Password trusts, and the user approves in the 1Password app | No public API yet. Approval frequency is set by 1Password. Filling may need the extension in the browser | Promising later if 1Password opens it. Track it, do not build on it |
| 6 | **Bitwarden Agent Access with the broker as the remote client** | Pair once with a token; the broker requests by domain and types the result. The `example` provider allows tests with no real vault | Early preview, so the protocol may change. Approval semantics on the `listen` side were not checked | Good fit for "bring your own vault": open protocol, local, TOTP included |
| 7 | **live-web's own store in the OS keychain**, with save-on-handoff: when the person signs in through the handoff, the broker offers "save for next time", as a password manager does | Keychain or Secret Service or Credential Manager wrapper; capture from the handoff's own keystrokes to a password field, only on an explicit Save | live-web becomes a password store; same-user malware | Strong. Zero setup, one prompt per site |
| 8 | **Broker-owned passkey per site (the experiment above)** | Marionette now, CDP after the switch. Enrolment runs once per site, with approval, through the site's security settings. Keys in the keychain, `signCount` persisted | Fixed AAGUID; untested Marionette side effects; asserting UV with no human; sites that cap passkeys or demand attestation | **Best fit**: silent forever, phishing-proof, revocable at the site |
| 9 | **TOTP seeds in the vault**, codes computed by the broker | Read `totp` from the vault or the keychain; type the code into the matching origin | Holding the seed collapses two factors into one store | Strong. Silent 2FA. The user chooses this when adding the seed |
| 10 | **Emailed codes read by the broker from the user's webmail tab** | A broker-run tab (no agent session) in the signed-in profile opens the mailbox, finds the newest message from the sign-in's registrable domain, extracts the code, types it and closes the tab | Mailbox automation risk for the account; mail-format drift; Gmail's own detection | Good. No new OS permission; the model never sees mail |
| 11 | **SMS codes from Messages' `chat.db`, mail from Mail's store** | Full Disk Access for the broker binary, plus an `attributedBody` parser | FDA exposes every file the user owns to an agent-adjacent process, and Nix updates break the grant | Poor. Too much power for one code. Leave SMS to the handoff and steer accounts towards TOTP or passkeys |
| 12 | **Import cookies from Chrome or Safari** | Keychain prompt for Chrome Safe Storage; parse binarycookies with FDA | Looks like session theft to sites; DBSC makes Google sessions die; Windows ABE blocks it | Reject. Import passwords instead, and sign in once as a new device |
| 13 | **Declared agent identity (Web Bot Auth) where sites admit it** | Sign requests with a live-web key the user registers | Few sites honour it; a declared agent can be treated worse | Optional later, per the vision's "where the web admits it" |

## The two most promising paths

### Path A: a broker-held secret store with origin-bound filling (ideas 6, 7, 9 and 10)

**Why.** It works today with every site that has a password, needs no engine change, and removes the agent from the secret path entirely. It also turns the #92 handoff into a one-time event per site rather than per session expiry.

**Shape:**

- The agent states the intent ("sign in to this site"). The broker picks the handle bound to the tab's top-level origin, fills the username and password with trusted input, and taints those fields for redaction.
- 2FA:
  - TOTP from the vault or keychain, computed and typed by the broker
  - otherwise an emailed code from the webmail tab the broker runs
  - otherwise a handoff, whose alert says what to enter
- Secrets come from the user's choice of store:
  - live-web's own keychain items (the default, with no setup)
  - Bitwarden through Agent Access, paired once
  - later, 1Password if its agent API opens

### Path B: live-web enrols its own passkey per site (idea 8)

**Why.** It is the only path that makes sign-in silent for the life of the account and immune to injection. WebAuthn binds the credential to the RP ID, so the broker's own origin check becomes defence in depth rather than the only defence. The experiment shows that the engine already supports it without a patch.

**Shape:**

- **Enrolment.** After the first successful sign-in on a site that offers passkeys, the "Done" alert also asks: "Let live-web add its own passkey here, so you're not asked again?"
  - On yes, the agent opens the site's security settings, and the broker installs a virtual authenticator for that RP only and runs the ceremony.
  - The broker stores the key, credential ID, user handle and sign count in the keychain, then removes the authenticator.
- **Sign-in.** The same lend-and-remove sequence runs, with the stored credential only.
- **Revocation.** Delete the key in live-web, and remove "live-web" from the site's passkey list. The one place to revoke links to that list.

Path A comes first and Path B layers on it: a site with a passkey never touches Path A again.

## End-to-end UX, first run to day 100

| When | What happens | Interruption | Security argument |
| --- | --- | --- | --- |
| Install | Nothing is asked. No vault, no permissions | None | Nothing is stored yet |
| First public browsing | Search, read, act | None | No secrets involved |
| First sign-in need on site S (day 1) | The broker alerts: "Agent wants to sign in to S. [Use saved login] [Sign in myself] [Not now]". The first option appears only if a connected vault or keychain has a match | **1 per site.** Answers "may the agent be you on S" | The approval comes from broker-owned UI that the agent cannot click. The decision is stored per registrable domain |
| No saved login | Handoff (#92). The person signs in. On Done: "[Save for next time] [Add live-web passkey] [Neither]" | Same interruption, one more click | The password is captured only from the person's own keystrokes, only on Save, and never reaches the agent |
| Connect a vault (optional, lazily at the first prompt) | "Use Bitwarden" pairs once; later prompts list the vault's matches | Once ever | The pairing token stays in the keychain; the vault answers only by domain |
| 2FA on that sign-in | TOTP from the vault: silent. Emailed code: broker fetch after a one-time "Let live-web read sign-in codes from your mail on M?" SMS or push: the alert says "Enter the code from your phone" or "Approve on your phone" | 0, or 1 once per mailbox, or 1 per sign-in for SMS and push | A code goes only to the origin of the pending sign-in that asked for it; the model never sees mail or codes |
| Passkey enrolment | Done as above, after the person agrees | Covered by the Done click | The key is bound to S by WebAuthn and lent only during approved ceremonies |
| Days 2–30, sessions expire | Re-sign-in silently: passkey, then password with TOTP, then password with emailed code | **None** | The same origin binding as before, with no new grant |
| First payment, message or post on S | "Agent wants to pay €42 on S. [Once] [Always on S under €X] [No]" | 1 per site and class, set once | Approvals are user-owned, per site, capped, and revocable in one place |
| Day ~30: "unusual activity", puzzle or forced password reset | Handoff | Rare, site-driven | The site is asking the person; live-web must not answer for them |
| Day 100 | The user rotates a password in the vault, and live-web uses the new one without asking. The user opens the one place to review: sites, stored logins, passkeys, approvals and their last use, each with Revoke | None, unless the user wants it | Handles point into the vault, so a rotation propagates; revoking a passkey links to the site's own list |

Steady state is zero interruptions per day. The residual interruptions are push approvals, SMS-only accounts, puzzles and sites' own re-verification. The product can shrink the first two by suggesting, at the Done prompt, that the user add TOTP or a passkey to that account.

## Per-OS differences for distribution

| Concern | macOS | Linux | Windows |
| --- | --- | --- | --- |
| Secret store | Keychain. Its ACL names the binary, and an unsigned Nix path changes per update, so a Developer ID–signed helper keeps the ACL stable | Secret Service (GNOME Keyring or KWallet), often absent on headless hosts; an encrypted file is the fallback | Credential Manager or DPAPI |
| Local codes | Messages, Mail and Notification Center need FDA (not recommended) | No SMS on the host; KDE Connect or GSConnect (**unverified**) | Phone Link stores messages (**unverified**) |
| Platform passkeys | Entitlement, browsers only | None system-wide | Windows Hello. Firefox routes WebAuthn through the Windows API by default, and whether the soft token and virtual authenticators bypass it is **unverified** |
| Live-web passkeys (Marionette or CDP) | Measured working | Expected to match (same Gecko code); **untested** | **Untested** |
| Chrome session import | Keychain prompt; DBSC coming | Key from libsecret or a fixed fallback | App-bound encryption blocks it; DBSC is live |

## Experiments that would settle it cheaply

1. **Marionette side effects** (loopback, about an hour):
   - run `tests/device_probe_script.py` with and without `-marionette` and with `remote.prefs.recommended` false, then diff
   - check that an authenticator survives `WebDriver:DeleteSession`
   - check whether the port can be closed after setup
   - this decides whether Path B can ship before the Chromium switch
2. **Lend-and-remove timing:**
   - install the authenticator and one credential, sign in, then remove both
   - measure the added latency
   - check that another tab's concurrent `get()` fails rather than seeing the credential
3. **Origin-bound filling against injection.** On a loopback fixture, an injected instruction, a cross-origin iframe, a redirect during typing and a homograph host. Assert that nothing is typed outside the bound origin.
4. **Taint redaction.** Fill a fixture password, click "show password", then `look`, `read` and report. Assert that the value appears nowhere agent-facing.
5. **Bitwarden Agent Access with `--provider example`.** Pair, request and type, with no real vault. Measure the steps a user would see.
6. **Emailed-code fetch** from a loopback mailbox fixture. Code extraction with sender-domain matching; the agent's transcript is checked for absence.
7. **Real-site passkey enrolment**, opt-in, with the user present, on one or two of the user's low-value accounts:
   - record whether "new device" or "unknown authenticator" notices appear
   - record whether the AAGUID is shown or rejected
   - only after experiments 1 and 2
8. **#208** remains open for USB security keys. Path B makes it lower priority.

## Open questions for the user

1. **User verification.** Is it acceptable for live-web's authenticator to assert "user verified" with no human present, because the user approved the site once? The alternative is one Touch ID per day or per site, through a broker-owned prompt.
2. **Default store.** Should live-web's own keychain store be the zero-setup default, or should a bring-your-own vault be required so that live-web never becomes a password manager?
3. **Mail.** May the broker, not the agent, read sign-in codes from the user's webmail after one approval per mailbox?
4. **SMS.** Is Full Disk Access ever acceptable for SMS codes, or should SMS always go to the person? I recommend the person.
5. **Marionette now or wait.** Is enabling Firefox's own Marionette server for the length of a ceremony acceptable before the Chromium switch, or does Path B wait for CDP?
6. **Account changes.** May the agent add a passkey to the user's account (a security-settings change) with one approval at the end of a handoff?
7. **Redaction in images.** Masking a tainted field in a `look` image draws over the page, which `docs/decisions.md` forbids for refs. Is secret redaction an accepted exception?
8. **Approval granularity.** Should payments and messages be approved per site and class with caps, or per action until the user says "always"?
