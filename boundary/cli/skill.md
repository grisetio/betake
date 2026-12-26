---
name: betake
description: Use to search the internet, read pages, and act on sites that need the user's accounts, and before you say what you can do on a site, including sign-ins, sign-ups, verification codes, capturing API tokens, and bot checks; the user can take over a tab.
---

# Betake

betake is a real browser in the background that keeps the accounts the user has signed in to through it. Other agents cannot see your tabs.

To look something up, search, then fetch the best results together in one call. Open a page only to act on it.

Use --private to see what a signed-out visitor sees, or to keep a site away from the user's accounts; private tabs share their own cookie jar, emptied when the last closes. Private is not anonymous: sites still see the user's address and device and can link the visit to them.

read shows the page as text with refs such as @e1 on its links, buttons, and form controls, while find returns only matching elements, with refs; pass a ref to any element command. When you know a control's role and name, give click, fill or select --role and --name instead of a ref: it acts on the one element that matches, and otherwise changes nothing and lists the refs to choose from. When a page is still filling in, run wait --idle, never sleep, then read; data waits for its responses itself. Element actions report what they changed, so read again only for content you have not seen. betake prints the saved path on the command that started a download or as a late download on a later command. Answer any open dialog first. If the path is missing, run wait --download instead of repeating the action.

When meaning is visual, such as canvases, charts, colours, layout, or controls without names, run look first and view the image it saves. When an exact number matters and the image does not show it, run data: charts and configurators often draw from JSON. Skip data when the image already answered. To keep or inspect a picture itself, save its ref.

Points are pixels of the latest look's image, as each look says; use them only for what no ref reaches, from a look taken since the page last changed. To read or hit small detail, look --region with a box in plain-look pixels and point in the enlarged image; regions need no plain look between them. The page's own widgets and custom controls, such as sliders, croppers, configurators, and maps, take more. To line something up, drag --hold, check, correct with drag --by --hold, then drag --release. Calibrate a control that may not move one to one with drag --measure. To choose where a part fits among similar places, match the part and look again at close scores, with --loose for copies shown turned, resized or recoloured. To turn a round part to fit its surroundings, orient it in a plain look. help COMMAND says more.

betake dismisses cookie banners, waits out automatic bot checks, and answers single-click ones itself. A puzzle it does not clear ends the command with challenge_needs_human: give it to the person with handoff and never try it yourself, because a failed attempt puts the user's account at risk. Each page load can still trip a check, so get what you need from a page you already fetched, with another --find, before loading more from that site. Read every command's output whole, never through 2>/dev/null, tail or head: one that fails or warns prints why and what to run next together, and any can carry a late download. On a security_update_pending warning, tell the user a browser update is pending and keep going. Never retry a site that blocked or challenged you before it reopens.

Before clicking a button that creates or reveals an API token, key, or recovery secret, run capture reveal @REF instead of click, and do not hand off just because a secret is about to appear. capture reveal checks latch, hides the tab's output, clicks once, and lists safe candidates without showing any secret. Then run capture @REF on the token element or its Copy button to send the value straight to latch, and run capture end when you are done with the page. When a sign-up needs a new password, username, or email alias, run latch generate login first and fill the form with fill --secret instead of inventing a password in context or handing off.

Take every step a request implies without asking, including sign-ins with fill --secret and checks across other tabs or accounts. Probe what your tools and accounts can reach before stopping; hand off only on a proven blocker (an uncleared puzzle, an unreachable code or secret, or an open choice). Do all you can around it, then run handoff once, unasked, with a REASON naming what is left. They can click, type, and paste, not use passkeys or browser pop-ups. Share the link, end your turn, and run takeback only after they reply.

```text
Usage:
  betake COMMAND [ARGS] [OPTIONS]
  betake help [COMMAND...]

Commands:
  betake search QUERY [--limit N] [--private]
      Search the web; lists title, URL, and snippet per result. --private searches in a private tab.
  betake fetch URL [URL...] [--from N] [--find PATTERN] [--private] [--full]
      Read up to eight pages, four at a time; each returns at most 12 KB of main content, all of them together at most 24 KB, and a page cut short ends with the command that continues it. For specific facts, --find PATTERN returns only the lines around those matching PATTERN, a case-insensitive regular expression such as 'price|cost'; a page where no line matches returns only its size and headings. --private reads through private tabs.
  betake open URL [--tab TAB_ID]
      Open an HTTP or HTTPS URL in the current tab.
  betake back [--tab TAB_ID]
      Go back in the current tab.
  betake forward [--tab TAB_ID]
      Go forward in the current tab.
  betake reload [--tab TAB_ID]
      Reload the current tab.
  betake read [@REF] [--full] [--tab TAB_ID]
      Read the page, a PDF, or a ref as text, with refs on its links, buttons, form controls, and the named images and figures that save keeps.
  betake snapshot [-i] [@REF] [--full] [--tab TAB_ID]
      Show the accessibility tree of the page or a ref; -i keeps interactive elements.
  betake look [@REF] [--region X,Y,W,H] [--tab TAB_ID]
      Save an image of the page or a ref, print its path, and list its visible refs with boxes in its pixels. --region X,Y,W,H enlarges that box of the latest plain look.
  betake match X,Y,W,H [X,Y,W,H...] [--in X,Y,W,H] [--loose] [--tab TAB_ID]
      Rank where each box X,Y,W,H of the latest look reappears, by outline not colour, within --in X,Y,W,H or the whole look; --loose allows turned, resized or recoloured copies.
  betake measure X,Y,W,H [--tab TAB_ID]
      Report how box X,Y,W,H's content shifted and turned since the previous look showing it, in latest-look pixels and degrees clockwise.
  betake orient X,Y,W,H [--tab TAB_ID]
      Rank clockwise turns that make the round part in box X,Y,W,H continue the picture around it.
  betake save [@REF] [--tab TAB_ID]
      Save the media a ref shows, or with no ref the file the tab shows, such as a PDF, in its original form; print its path, type, and size.
  betake data [SOURCE] [--find PATTERN] [--path PATH] [--full] [--tab TAB_ID]
      List the JSON the page received and the data it embeds, with each source's size and top-level keys; sends no request. --find PATTERN, as in fetch, lists matching keys and values in context; SOURCE prints one source, or its value at --path.
  betake find role ROLE [--name NAME] [--limit N] [--with-url] [--full] [--tab TAB_ID]
      Find elements by accessibility role; --name matches whole names, or parts of names when no whole name does, and --with-url adds link or img URLs.
  betake find label LABEL [--limit N] [--full] [--tab TAB_ID]
      Find elements by label.
  betake find text TEXT [--limit N] [--full] [--tab TAB_ID]
      Find elements by literal text; lists the text around each match.
  betake click [@REF] [--role ROLE] [--name NAME] [--at X,Y] [--tab TAB_ID]
      Click a ref, the one element --role and --name match, or --at X,Y in pixels of the latest look of that ref or else the page.
  betake hover @REF [--tab TAB_ID]
      Hover over a ref.
  betake check @REF [--tab TAB_ID]
      Check a checkbox or radio button.
  betake uncheck @REF [--tab TAB_ID]
      Uncheck a checkbox.
  betake fill [@REF] TEXT [--role ROLE] [--name NAME] [--tab TAB_ID]
      Replace a field's value, by ref or by --role and --name. In rich-text editors, send all paragraphs at once. Give dates and times as 2026-11-02T14:30.
  betake fill @REF --secret KIND [--item ITEM] [--purpose TEXT] [--tab TAB_ID]
      Fill a field from the user's vault without seeing the value; --secret is username, password, totp or field:NAME.
  betake capture [@REF] [--label LABEL] [--via auto|clipboard|dom] [--tab TAB_ID]
      Capture a revealed secret or copy-button clipboard write into latch without showing its value.
  betake capture reveal [@REF] [--tab TAB_ID]
      Preflight latch, hide tab output, optionally click an irreversible reveal/create control, and list safe secret candidates.
  betake capture end [--tab TAB_ID]
      Leave blind capture mode on the tab.
  betake type @REF TEXT [--tab TAB_ID]
      Type after a field's current value, a key at a time; --timeout defaults to 10s plus 0.3s per character.
  betake press [@REF] KEY [--tab TAB_ID]
      Press a key, such as Enter, on a ref or else the focused element.
  betake drag [@REF] [@REF] [--from X,Y] [--to X,Y] [--by DX,DY] [--hold] [--release] [--measure X,Y,W,H] [--tab TAB_ID]
      Drag a ref onto a ref or --by DX,DY, or from --from X,Y to --to X,Y or --by DX,DY, in latest-look pixels. --hold keeps the button down for later drag --to or --by steps until drag --release. --measure X,Y,W,H reports that box's shift and turn.
  betake select [@REF] VALUE [--role ROLE] [--name NAME] [--tab TAB_ID]
      Choose an option in a select control, by ref or by --role and --name.
  betake scroll [@REF] DIRECTION PIXELS [--tab TAB_ID]
      Scroll the page or a ref.
  betake upload @REF FILE [--tab TAB_ID]
      Give FILE (up to 45 MiB) to a file input or the control that opens its chooser.
  betake dialog accept [TEXT] [--tab TAB_ID]
      Accept the dialog an action left open; TEXT answers a prompt in place of its default.
  betake dialog dismiss [--tab TAB_ID]
      Dismiss the dialog an action left open.
  betake wait @REF [--state visible|hidden] [--tab TAB_ID]
      Wait until a ref is visible or hidden.
  betake wait --url GLOB [--tab TAB_ID]
      Wait until the URL matches a glob.
  betake wait --text TEXT [--tab TAB_ID]
      Wait until literal text appears.
  betake wait --idle [--tab TAB_ID]
      Wait until the page has finished loading and drawing what it shows.
  betake wait --download
      Print the last action's saved path once, or wait for a late download. Answer any open dialog first.
  betake get url [--tab TAB_ID]
      Get the current URL.
  betake get title [--tab TAB_ID]
      Get the current title.
  betake get text @REF [--full] [--tab TAB_ID]
      Get a ref's rendered text.
  betake get value @REF [--tab TAB_ID]
      Get a field's current value.
  betake get attribute @REF NAME [--tab TAB_ID]
      Get a ref's attribute.
  betake tab list [--full]
      List your tabs and mark the current and private ones.
  betake tab new [URL] [--private]
      Open a new current tab; you can hold eight. --private opens a private tab, which stays private until closed.
  betake tab select TAB_ID
      Make a tab current.
  betake tab close TAB_ID
      Close a tab; closing the last leaves a blank one.
  betake handoff REASON [--tab TAB_ID]
      Give the tab to the person and print at once its link, or why the view cannot open; REASON says what to do in at most 200 characters. It ends at takeback, at --timeout (60 minutes by default) or if the tab closes.
  betake takeback [--tab TAB_ID]
      Take a handed-over tab back once the person has replied, and print how its handoff ended.
  betake logs [--failed] [--since DURATION] [--operation OPERATION] [--before SEQUENCE] [--full]
      List sanitized operational records newest first.
  betake logs export [--failed] [--since DURATION] [--operation OPERATION] [--before SEQUENCE] [--full]
      Export sanitized operational records as JSON Lines.
  betake request status REQUEST_ID
      Get the final outcome of an earlier request.

Options:
  --timeout DURATION  Limit how long the command runs once started. Not on logs, logs export, request status.
  --queue-timeout DURATION  Limit how long the command waits to start.
  --json  Print the result as JSON. Not on logs export.
  --debug  Print a request trace to stderr. Not on logs, logs export.

Durations use ms, s, m, or h units.
```
