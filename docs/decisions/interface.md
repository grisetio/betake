# Interface

## Rich-text replacement is one edit (2026-12-25)

Editors can move focus as soon as the first change arrives. Clearing first risks losing the draft, and typing by character can send the rest to another field. The agent already distinguishes replacement from typing, so a separate paste command would add a choice without solving either problem. A clipboard shortcut would also put unrelated clipboard data at risk (#936).

Editors can accept a paste by canceling the browser's default action and updating their own document. The event result alone cannot distinguish that from a refusal. Plain text alone can also lose empty paragraphs when an editor folds consecutive line breaks. A rich representation may describe paragraph boundaries and whitespace, but the supplied text must stay literal.

Chrome's text insertion API produced separate edits at line breaks. Its HTML command bypassed the editor's input handlers and failed under Trusted Types. For a single clipboard-free edit we accept synthetic events on Chrome, which a page may reject, and no native undo entry when the page leaves insertion to the driver.

## Looks show the page unaltered (2026-10-28)

Labels drawn on the image hid the small targets agents most needed to see and gave no benefit in the October 2026 benchmark ([look marks benchmark](../research/look-marks-benchmark-2026-10.md)), so refs are listed beside the image instead.

## Dialogs wait for the agent (2026-10-28)

Confirming a deletion or answering a prompt is the agent's decision. When a dialog nobody answered is dismissed, both the report that left it open and the command that dismissed it say so, because an agent that misses either answers a dialog that is already gone (#151).

## Uploads go through the agent's own reads (2026-10-28)

The agent's CLI reads the file, so an agent can upload only what it could already read and a sandbox around it still holds (`boundary/cli/cases/upload-file/case.json`). Files in betake's own state are refused so that neither a page nor a slip can send them out (#107).

## Transfer size fits the existing frames (2026-12-25)

We chose 45 MiB per upload or download (#930). An upload expands to 60 MiB in base64, leaving 4 MiB for metadata in both the CLI and Firefox frames. Browsers write downloads to disk, but the adapters and broker still hold whole files in memory. Four files at this limit fit in one adapter message even with a full metadata frame. Larger archives need streaming rather than another increase in memory use.

## Page data and media come from what the tab holds (2026-10-28)

Reading data from the responses a tab already received adds no load and nothing the page can observe (#106). A media source the page never loaded is loaded in the page at the page's own address, because a separate client would look unlike the browser and a page's service worker sees the address of every image its page loads (#169).

## Data names what it could not keep (2026-12-25, #935)

`data` keeps limits on what it holds, because they bound the memory a tab costs while no agent has asked about it, and some page passes any limit. It names what the limits dropped in the result the agent already gets, so an agent can tell a page that sent nothing from one that sent too much. The note carries counts, redacted addresses and sizes, never content.

WebSocket messages are counted, not kept, because a feed never ends and its messages only mean something in order. The browser's own WebSocket reporting supplies the counts, so the page can notice nothing. Accepted limits: what a worker receives, a response that declares JSON but does not parse, an event stream and a meta tag past its limit are still left out without a note.

## A fetch fits in one tool result (2026-12-25, #924)

An agent harness cuts a long tool result, and what goes missing is an error, a late download, or the command that continues a page. Claude Code keeps 30,000 characters of a command's output, so the pages of one call share a content budget that leaves room below that for each page's own lines. It leaves two long pages whole at their own limit.

A find that matched nothing used to return the page itself, to save the agent a second call. Over 2,000 recorded misses returned about 6 MB that way, so a miss now returns the page's headings, which help an agent choose the next pattern, and the command that reads the page, which reuses the load. The headings come from the page's own markup, because in the extracted text a comment in a code sample looks like a heading.

## Search results are held to the sites a query names (2026-12-25)

An engine may ignore `site:`: 194 of 207 single-site queries that fell back to Bing returned nothing from the site asked for, and its unrelated pages read as matches (#922). Every engine's results are checked, not only the fallback's, because 49 of 937 such queries on DuckDuckGo came back without the site too. Only the host is checked, never the path in `site:`, because sites add a locale or move pages to other paths, and dropping a right page as if none existed costs more than showing a neighbour of it. Bing is asked for one fixed market because its answers otherwise drift into other languages; the accepted cost is that a query in another language gets that market's ranking.

## Sessions separate agents, not users (2026-10-26, 2026-10-30)

Sessions keep agents from colliding, not from a hostile local process: every caller already runs as the same user and can read the profile on disk, so no command needs a credential. There is no operator role. The defence against an agent a page manipulates is the design: nothing dangerous to call, no page JavaScript, and refusal of betake's own state files. The browser runs only while sessions use it, so it costs nothing while unused.

## Stored files are kept apart by session (2026-12-25)

A sandboxed agent that reaches the broker through a forwarded socket reads its looks and downloads through a mount of the broker's data directory. One shared directory showed it every other session's files, so each session has its own, and a sandbox should mount only that one (#932). The directory goes away with its last file, because keeping it would leave one directory for every session that ever ran. Accepted risk: a mount made before the session's first file, or kept past the expiry of its last, has to be made again.

This keeps sessions from seeing each other's files by accident. It is not a barrier to a process that runs as the same user, as above.

## Private is not anonymous (2026-10-29)

The private browser presents the same device, add-ons, prefs and pacing as the signed-in one, because a second device seen from the same address is itself a detection signal. Sites still see the user's address and device and can link the visit to the user. Its fresh profile at every start is an accepted cost: cookie-banner rules and the content blocker load cold (#176).

## A private tab's looks and saves are output, not records (2026-11-20, user)

Files that `look` and `save` write from a private tab are what the agent asked for, so they are kept like other captures. Deleting a private tab's files when its cookie jar is discarded was rejected, because it needs a mapping from each file to its tab, and private tabs exist to read and save pages. Accepted risk: those files outlive the jar by up to the capture expiry.

## A name matches whole before it matches in part (2026-12-26)

Labels carry counts, prices and states that an agent cannot know before it reads the page, and 439 of the 2,038 `not_found` errors in the usage behind #934 were a `--name` that had to match in full. A part of a name now matches, but only when no element has the whole name, so `Save` still means the button named Save where the page also has Save as draft. Rejected: a separate option for partial matches, because the agent learns that it needs it from a failed call, and matching parts always, because the exact name could then no longer single out its element. A blank name is refused, because an empty shell variable would otherwise match every element.

## An action can name its element, and a secret cannot (2026-12-26)

A click, fill or select by role and name saves the find that only fetches a ref, and the empty refs that failed pipelines passed on (#934). It acts only on a single match. Several matches change nothing and come back as refs, because choosing the first would act on whichever the page put first. The report names the element it reached, since the agent may have given only part of the name.

A fill with `--secret` still takes only a ref. The page chooses its names and a name can match in part, so a page could decide which field receives the secret. With a ref, the agent has seen the field before the secret goes there. A tab in blind capture refuses these actions altogether, because whether a guessed name matches would confirm part of a secret that the page shows.

## Image addresses are cleaned and link addresses are not (2026-12-26)

An image address is often signed, and an agent passes on what it is shown, so a find of images with `--with-url` redacts credentials and signatures as the record of a saved source does. The redacted address still tells the images apart, and saving by ref fetches the picture without it. A link keeps its address whole because the agent opens it. An image drawn from inline data shows only its type, because its bytes would fill the output.

## Waiting for a page to finish is asked for, and gives up on what never ends (2026-12-25, #933)

Agents ran shell sleeps between commands and read pages before they had filled in, so `betake wait --idle` ends when the page stops loading and changing, and `data` waits for the responses it lists. Neither `open` nor `read` waits this way by default, because every static page would pay for it.

A long poll never ends and some pages never stop changing, so a wait for complete silence would always run to its timeout on them. The wait instead gives up on a request that has been open for a while and on a page that keeps changing, and says so, because the agent must know that content may be missing. Pictures and event streams never hold it: a picture carries no text, and a stream is open for as long as the page is.

The broker builds the idle wait from the adapter's `settle` and its request events, so all engines wait alike and the adapter needs no second kind of quiet. `data` waits in the adapter, because only the adapter knows which requests may return JSON.

Only the idle wait, and a `read` or `fetch` whose text arrived late, also wait for the frames a page shows to stop changing. Doing so after every click, `open` and `data` was rejected, because one advertisement that animates in a frame would hold each of them to its limit.

Accepted limit: content that a timer draws, with no request behind it, is not seen as loading. `betake wait --text` covers a page whose finished text the agent knows.
