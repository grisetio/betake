# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `click`, `fill` and `select` take `--role ROLE --name NAME` in place of a ref. They act on the one element that matches and name it in the report. When several match, nothing changes and the refusal lists their refs. `fill --secret` still takes only a ref.
- `find role img --with-url` gives the address each image shows, with credentials and signatures redacted and inline data cut to its type.
- `betake wait --idle` waits until a page and the frames it shows have finished loading and drawing, in place of `sleep`. It lets go of a request open for over 10 seconds and of a page that never stops changing, and prints a line that says so (#933).

### Changed

- Ordinary journal appends no longer scan the entire journal. The first start after an update adds an index to an existing journal, which an older betake still opens.
- The broker starts sooner and in less memory, checks a journal one record at a time, and loads its page classifier once.
- `fetch --find` searches long pages in one pass.
- `betake fetch` waits for a busy site's turn until the request's own deadline, before it opens a tab, and the wait no longer counts against the time a page has to load.
- `betake fetch` help says it loads its eight pages four at a time, as it does.
- Looks, downloads, saves, and diagnostic captures are stored under a directory of the session that made them, so a mount of one session's directory shows no other session's files. Files stored by an earlier version still expire after 24 hours.
- Raised the per-file upload and download limit from 25 MiB to 45 MiB (#930).
- `find role ROLE --name NAME` matches part of a name when no element has the whole name, and refuses a blank name.
- `betake data` waits up to 10 seconds, or until just before `--timeout`, for JSON responses that are still loading instead of asking for another run after about a second (#933).
- `betake read` and `betake fetch` wait up to 4 seconds for a frame that is still loading when neither the page nor its frames show any main text yet (#933).
- The broker and browser adapters now require adapter protocol 5.0 for guarded secret fills, `page_data` skipped-source reporting and wait limits, structured covered-element diagnostics, frame-aware `settle`, and cross-engine request events. Upgrade them together.

### Fixed

- A page load whose stored time falls outside the calendar no longer leaves a journal transaction open.
- A Linux host without `DISPLAY` or `WAYLAND_DISPLAY` presents betake's built-in display when a monitor is plugged in, instead of failing every browsing command with `identity_incompatible`.
- `betake machine identity` applies after a failed launch and clears the refusal that launch left, so the next command starts the browser without a broker restart.
- Commands wait up to about a second for a broker that is still starting before they report that it is not running.
- `betake search` keeps only results on the hosts a query's `site:` terms name, asks Bing for one fixed market and language, and says what to try next when nothing is left, instead of listing Bing's unrelated pages as matches (#922).
- `betake fetch` exits 1 when every page failed, still printing a line per page, and 0 when at least one was read.
- A site that gives `betake fetch` no turn in time fails only its own URLs, and pages already read are returned when the deadline stops the others.
- `betake fetch --from 0` reads from the start instead of being refused.
- `fetch` and `read` report verification and forced sign-in walls instead of returning them as page content. A single blocked fetch fails, and a batch keeps each URL's result but exits nonzero if a wall leaves it with no successful pages.
- `betake doctor` passes on a host that only sets `BETAKE_SOCKET_PATH` to a live forwarded broker, and skips the checks of the broker install there.
- `select`, `check`, `uncheck`, `click` on a hidden choice, and `press @REF` reach controls in shadow roots and frames, outside the Tab order, or far down it, instead of answering "click it first" for a click that fails the same way. A control that refuses the focus names the cause and a next step that works.
- `select` chooses the named option when the page changes the list as the select takes focus, and steers again when the page redraws or closes the open dropdown.
- `select` and `check` wait for a page that shows the new state late, and `select` says so when the page takes the choice and then resets it.
- `fill` now replaces multiple paragraphs in a rich-text editor in one edit without using the clipboard. An already focused editor no longer needs to fit on screen for a click (#936).
- `wait --download` now tells the agent to answer an open dialog first and can repeat the preceding browser action’s saved paths once without downloading the files again (#930).
- `fill --secret` now works on same-origin scripted sign-in forms that omit the method. It blocks native form submissions in that document to keep credentials out of GET URLs. Explicit GET forms report `unsafe_form` instead of `origin_mismatch`.
- Named the JSON responses, embedded scripts, and WebSockets `betake data` skips, with how many, why, and their addresses and sizes, instead of reporting that the page received no JSON.
- Decoded compressed bodies in Firefox: `betake data` had dropped compressed JSON as unreadable, and `betake save` had written compressed images and documents undecoded.
- Told agents what covers a ref and how to get past it, with the scroll that clears a fixed bar or the control that closes a menu, banner or panel, instead of telling them to wait. A click that would miss its ref no longer reports `covered by another element: nothing`.
- A page with an open event stream no longer makes `betake data` report a JSON request that is still loading (#933).

## [0.2.0] - 2026-12-20

### Added

- Blind vault sign-in (`fill --secret`), passkey support, secret redaction, and the cookie socket against `latch`, migrated to `latch-browser-v1`.
- Blind secret capture (`betake capture`) against `latchd`, with candidate discovery, DOM and clipboard extraction, and agent skill guidance.
- Split-digit OTP box filling with read-back status, filled-target tracking, field-aware selection, inline wait, expiring TOTP scrubbing, and masking in adapter protocol v4.
- Session isolation fallback to `T3CODE_THREAD_ID`, then `T3_THREAD_ID`, when `BETAKE_SESSION` is unset or empty, while forwarding the raw client session value to `latch`.
- `Justfile` task entrypoints, `.editorconfig`, GitHub Actions CI workflows, automated comment and script checks, and repository meta-docs (`SECURITY.md`, `CONTRIBUTING.md`, `CHANGELOG.md`).

### Changed

- Replaced `betake login` with agent-driven `fill --secret` flows, keeping an active vault fill nonce across consecutive fills on a form and retrying once with a fresh nonce if denied.
- Updated CLI credential handling to exit non-zero on unfilled secrets, default to a 55-second timeout, skip read-only form fields, and report richer candidates.
- Updated `README.md`, `docs/setup.md`, and generated `SKILL.md` guidance for public GitHub URLs, blind capture, sign-up login generation in `latch`, webmail verification codes, and high-agency handoffs.

### Fixed

- Treated retired `page.login` entries as readable when loading stored journal records.

## [0.1.0] - 2026-12-05

### Added

- Initial macOS Apple Silicon (`aarch64-darwin`) release of `betake` with patched Firefox `161.0.1` (patches `0001`-`0008`).
- Self-bootstrapping `betake install`, `betake uninstall`, `betake doctor`, and `betake skill` commands.
- Declarative Home Manager module (`homeManagerModules.default`) and loopback handoff default.
- Refreshed `SKILL.md`, `README.md`, `docs/setup.md`, and `FSL-1.1-ALv2` license.

[Unreleased]: https://github.com/grisetio/betake/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/grisetio/betake/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/grisetio/betake/releases/tag/v0.1.0
