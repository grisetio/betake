# Benchmark baseline, October 2026

Evidence for the "Model-facing interface" direction in `docs/decisions.md`. It is dated evidence, not a requirement.

## Conditions

- Date: 2026-10-26.
- Model: `openai-codex/gpt-6.1-sol`, the default in the Pi settings, thinking level `high` as reported by Pi 1.4.0.
- Skill: nix-hosts `home/common/agents/pi/skills/live-web` at `757d256c3eec9ab3b16ba72cee4ed7e06808d772`.
- CLI: this repository at `f718f9f` plus the benchmark commits; pinned Camoufox 156 with uBlock Origin and Consent-O-Matic.
- Command: `python -m benchmark run --public` with the underlying Pi binary, one fresh isolated broker, browser, and throwaway profile per task, one run of the full 14-task suite.
- The `pi` on this machine is a wrapper that re-exports the managed live-web credential paths and adds extensions and skills. The runner refuses wrappers; the baseline used the unwrapped binary.
- Wall time is inflated: agent shells on this machine are timer-throttled by macOS, and every task also pays for a cold browser start. Compare time only between runs on the same machine.
- Prompt tokens are input plus cache reads and writes. Each model call resends the context, so this grows with calls.

## Results

| Task | Success | Tool calls | Model calls | Prompt tokens | Uncached | Output tokens | Tool output chars | Time (s) | Bypasses |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| form-register | yes | 6 | 7 | 27636 | 12148 | 829 | 15848 | 31.1 | 0 |
| form-shipping | yes | 7 | 8 | 34497 | 6849 | 982 | 16608 | 70.5 | 0 |
| listing-lookup | yes | 6 | 7 | 26471 | 9831 | 773 | 14416 | 31.9 | 0 |
| listing-count | yes | 9 | 10 | 43014 | 13958 | 937 | 16057 | 39.1 | 0 |
| docs-retry | yes | 6 | 7 | 22187 | 4907 | 751 | 10359 | 32.9 | 0 |
| docs-removed-flag | yes | 5 | 6 | 18205 | 4765 | 668 | 10269 | 26.8 | 0 |
| article-detail | yes | 3 | 4 | 10861 | 4333 | 532 | 10319 | 17.4 | 0 |
| search-then-read | yes | 6 | 7 | 22506 | 5738 | 755 | 10489 | 28.3 | 0 |
| reviews-load-more | yes | 6 | 7 | 23442 | 5394 | 791 | 11602 | 27.1 | 0 |
| shop-compare | yes | 8 | 9 | 31778 | 5538 | 1000 | 11082 | 40.4 | 0 |
| shop-in-stock | yes | 3 | 4 | 10755 | 4355 | 518 | 9664 | 20.2 | 0 |
| public-search | yes | 6 | 7 | 27102 | 12638 | 696 | 29532 | 29.0 | 0 |
| public-article | yes | 3 | 4 | 14194 | 10994 | 534 | 25391 | 20.7 | 0 |
| public-docs | yes | 4 | 5 | 24377 | 10425 | 615 | 33525 | 25.8 | 0 |
| total | 14/14 | 78 | 92 | 337025 | 111873 | 10381 | 225161 | 441.2 | 0 |

A separate loopback-only run of the same build also gave 11/11 successes and 65 tool calls; per-task counts differed by one on two tasks, so counts repeat closely.

## Observed friction

1. Every task opens with a read of the skill file (9168 characters), then an administrator status and workspace check, then a browser start bundled with the first open. That is two calls before the first page and about 9 KB of the 10 KB minimum tool output.
2. Form tasks spent one call on `live-web --help` to learn the fill, select, and check syntax, which the skill does not document.
3. Pagination and load-more tasks repeat click, read, snapshot on every step because refs must be re-published; listing-count took 9 calls for 6 pages.
4. Every action is followed by a separate read or snapshot to see what changed; in shop-compare, 4 of 8 calls were click, read, snapshot cycles.
5. One search-engine step used a `find` that returned nothing (11 characters) before the agent fell back to read.
6. Public pages return 16 KB per read; public tasks carry 25 to 34 KB of tool output against 10 to 17 KB for loopback tasks.
7. No command exited non-zero and no bypass was recorded; the agent batched several `live-web` invocations per bash call, so tool calls understate CLI invocations.

## Action change reports, 2026-10-26

Evidence for issue 88, "Actions report what they changed". Both runs used the loopback suite only (no `--public`), the same model, Pi binary, and pinned Camoufox as the baseline, one run each, on the build that reports changes in every input action result.

- Run A kept the nix-hosts skill unchanged. That skill still says "Actions do not return a new observation" and tells the agent to read or snapshot after every action.
- Run B used a scratch copy of the same skill whose only change replaced that sentence with a description of the action report. Nothing in nix-hosts was edited.

| Task | Baseline calls | Run A calls | Run B calls | Run A tool output chars | Run B tool output chars |
| --- | --- | --- | --- | --- | --- |
| form-register | 6 | 6 | 5 | 16072 | 15946 |
| form-shipping | 7 | 7 | 5 | 17015 | 10864 |
| listing-lookup | 6 | 7 | 9 | 14626 | 12209 |
| listing-count | 9 | 9 | 10 | 16407 | 13050 |
| docs-retry | 6 | 6 | 6 | 10479 | 10904 |
| docs-removed-flag | 5 | 5 | 5 | 9957 | 10160 |
| article-detail | 3 | 4 | 3 | 10330 | 10744 |
| search-then-read | 6 | 6 | 7 | 10677 | 11102 |
| reviews-load-more | 6 | 6 | 6 | 11681 | 11742 |
| shop-compare | 8 | 9 | 7 | 11347 | 11801 |
| shop-in-stock | 3 | 3 | 3 | 9664 | 10089 |

| Total | Baseline | Run A | Run B |
| --- | --- | --- | --- |
| Success | 11/11 | 11/11 | 11/11 |
| Tool calls | 65 | 68 | 66 |
| Prompt tokens | 271352 | 284199 | 268802 |
| Tool output chars | 136713 | 138255 | 128611 |
| Time (s) | 365.7 | 361.9 | 341.0 |

Baseline figures are the loopback rows of the baseline table above. Neither run used fewer tool calls than the baseline; success did not drop. The baseline's own repeat run differed by one call on two tasks, so a delta of one to three calls is inside run-to-run variation.

Why calls did not fall:

1. Fixed overhead is not affected by action reports. Reading the skill, the administrator status and workspace check, and the browser start with the first open take three calls of the three to nine per task.
2. The agent bundles `click`, `read`, `get url`, and `snapshot` into one shell call, so the follow-up observations that reports make redundant were already counted as part of the action call.
3. A navigating action reports only the new URL and title, as the issue specifies, so pagination tasks (listing-lookup, listing-count) still need a find or snapshot to obtain refs on the new page.
4. Only run B told the agent that reports exist; it saved calls on form-shipping (7 to 5), form-register, and shop-compare, and spent more on the pagination tasks.

## Generated skill and implicit sessions, 2026-10-26

Loopback suite, same model and Pi binary as the baseline, one run at live-web `348ebf7`: implicit sessions (#93), action change reports (#88), and the skill generated from the command registry. The harness starts the browser before each task, as the browser will start on demand; the agent holds no credential.

| Total | Baseline | This run |
| --- | --- | --- |
| Success | 11/11 | 11/11 |
| Tool calls | 65 | 62 |
| Prompt tokens | 271352 | 202522 |
| Output tokens | 8664 | 2642 |
| Time (s) | 365.7 | 267.8 |

The status, workspace, and browser-start steps disappeared, and form tasks fell from 6–7 to 4 calls. Pagination tasks rose (listing-lookup 6 to 9, reviews-load-more 6 to 8): `read` returns text without refs, so after each page the agent spends a `find` or `snapshot` call to get the next control's ref.

## Refs inline in read output, 2026-10-26

Loopback suite, same model and Pi binary as the previous section, one run at live-web `7b099ba`: `read` marks links, buttons, and form controls with their refs, published alongside snapshot refs. The skill is generated from the registry, as in the previous run.

| Total | 348ebf7 | This run |
| --- | --- | --- |
| Success | 11/11 | 11/11 |
| Tool calls | 62 | 51 |
| Prompt tokens | 202522 | 162430 |
| Output tokens | 2642 | 2312 |
| Time (s) | 267.8 | 227.8 |

Pagination tasks no longer spend a `find` or `snapshot` per page: listing-lookup fell from 9 to 5 calls and reviews-load-more from 8 to 6. Prompt tokens fell 20%, so the markers cost less than the calls they replace. The run is a single sample; the baseline's own repeat differed by one call on two tasks.

## Search and fetch, 2026-10-26

Evidence for issue 89, "Single-call search and parallel fetch". Full 14-task suite with `--public`, same model and unwrapped Pi binary as the baseline, pinned Camoufox 156, one run at live-web `9f13123` with the skill generated from the command registry. The build also includes implicit sessions (#93) and action change reports (#88), so deltas on tasks that do not search or fetch show what those changes alone did, and none of the deltas below isolate #89.

| Task | Baseline success | Success | Baseline calls | Calls | Baseline prompt tokens | Prompt tokens | Baseline tool output chars | Tool output chars |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| form-register | yes | yes | 6 | 6 | 27636 | 20386 | 15848 | 8927 |
| form-shipping | yes | yes | 7 | 5 | 34497 | 17701 | 16608 | 9842 |
| listing-lookup | yes | yes | 6 | 9 | 26471 | 32570 | 14416 | 9617 |
| listing-count | yes | yes | 9 | 10 | 43014 | 38327 | 16057 | 10757 |
| docs-retry | yes | yes | 6 | 5 | 22187 | 16162 | 10359 | 7944 |
| docs-removed-flag | yes | yes | 5 | 4 | 18205 | 12627 | 10269 | 7351 |
| article-detail | yes | yes | 3 | 3 | 10861 | 9928 | 10319 | 8392 |
| search-then-read | yes | yes | 6 | 5 | 22506 | 16081 | 10489 | 8089 |
| reviews-load-more | yes | yes | 6 | 8 | 23442 | 26392 | 11602 | 8552 |
| shop-compare | yes | no | 8 | 6 | 31778 | 20394 | 11082 | 8257 |
| shop-in-stock | yes | yes | 3 | 3 | 10755 | 9424 | 9664 | 6803 |
| public-search | yes | yes | 6 | 4 | 27102 | 18032 | 29532 | 19540 |
| public-article | yes | yes | 3 | 2 | 14194 | 8954 | 25391 | 17668 |
| public-docs | yes | yes | 4 | 2 | 24377 | 8919 | 33525 | 16854 |
| total | 14/14 | 13/14 | 78 | 72 | 337025 | 255897 | 225161 | 148593 |

Deltas on the four search-and-read tasks:

| Task | Calls | Prompt tokens | Success |
| --- | --- | --- | --- |
| search-then-read | 6 to 5 | 22506 to 16081 | yes to yes |
| public-search | 6 to 4 | 27102 to 18032 | yes to yes |
| public-article | 3 to 2 | 14194 to 8954 | yes to yes |
| public-docs | 4 to 2 | 24377 to 8919 | yes to yes |
| sum | 19 to 13 | 88179 to 51986 | 4/4 to 4/4 |

What the agent did:

1. public-search ran `search ... --limit 3`, then `fetch` of the best result, then an `open` of the same page that the fetch had already returned. public-article was one `fetch`; public-docs was one `fetch --full` piped to a file and searched with `rg` in the same shell call. Each of those two used the skill read plus one call.
2. search-then-read stayed on the loopback search form (`open`, `snapshot`, `fill`, `click`, `read`): loopback pages are not reachable through a public engine, so `search` does not apply there. Its one-call saving comes from the generated skill and action reports, not from #89.
3. Fetch output is bounded at the registry limit, so the long public pages returned 11 to 12 KB instead of 16 KB reads, and the model received less tool output on every public task.

Failure to report: shop-compare failed its request check ("never requested GET /shop-a/p/trailhead-40l, GET /shop-b/p/trailhead-40l"). The agent started with one `fetch` of the two shop index pages (397 characters of output), then opened each index and clicked through, and its final answer named Ridgeline Supply as cheaper by $0.40. The check requires the product pages to be requested and the run did not request them. The transcript keeps only output sizes, so what the fetch returned is not recorded; the likely cause is that `fetch` returns main content without link targets, which gives an agent no URLs to fetch next from a listing page. One run cannot say whether the failure repeats, so success is unchanged on the four search-and-read tasks and lower by one task on the suite.

## Loopback rerun with search, fetch, and linked fetch content, 2026-10-26

One loopback run at `2f2de75` (search and fetch merged; fetched content keeps link targets): 56 tool calls, 185446 prompt tokens, 2578 output tokens, 255 s. shop-compare answered correctly but failed its page check because the agent read prices from the shop listings instead of the product pages. The listings show the same prices, so the check was over-specified and now requires only the shipping page. Under the corrected check the run is 11/11. Against the read-refs run (51 calls, 162430 prompt tokens), single runs vary by about five calls on this suite, so loopback totals neither improved nor regressed measurably; the search-and-read gains are on the tasks in the previous section.
