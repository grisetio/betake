# Pacing

## Fixed limits, never probing (2026-10-26)

Agents gain speed from parallel work across sites, never from pushing one site harder. Limits are fixed, and stricter for accounts, because the detection threshold is invisible and finding it live means crossing it from the user's own address. Limits loosen only when the detection report shows a site stays clean.

## A fetch loads four of its eight pages at a time (2026-12-25)

Loading all eight at once was rejected (#923). Throughput stopped growing at four parallel loads, while eight doubled the time each load took and used about 30% more CPU per load ([load measurements](../research/vision-2026-10/scale-and-economics.md#throughput-and-latency-of-loads)).

## A fetch waits for a site's turn until its own deadline (2026-12-25)

A page used to spend its load limit on waiting for its site's turn, so pages failed on a site that was only busy, and the agent paid another call to fetch them (#923). The wait now ends with the request. The accepted cost is that one busy site can hold back the answer for the other pages until then; the agent shortens that with a shorter timeout.

## Puzzle solvers per family, proven first (2026-10-31)

betake may carry solvers for puzzle challenges, preferring one per puzzle family, such as slide-into-gap, rotation or ordered clicks, over one per site or vendor. Agents with general visual commands still failed the families that need judgement rather than precision, at about half on rotation and ordered glyph clicks (#277). A family is attempted on live sites only after its solver passes reliably on the first try in local benchmarks, and only where per-site measurement shows it stays clean, because failed or unusual attempts escalate and put accounts at risk.

## Detection is measured per site from real use (2026-10-26)

No lab target predicts challenge and block rates, so they are measured per site from real use rather than assumed.

## Only challenges the person would see pause a site (2026-11-29)

Vendor scripts embed challenge frames on ordinary pages, often hidden or a pixel wide, so a frame alone paused sites whose pages showed no check (#458). A challenge frame now counts only when it is visible and large enough within the viewport to be seen. The accepted risk is that a real check drawn very small, or below the fold, passes as an ordinary page. A challenge load the tab has already moved past does not pause its site, because nothing was left to clear.

## Reading a wall is not consent to interact with it (2026-12-25)

A site can replace its content with a check without navigating (#926). Reading must not click a widget or retry the site. Footer links can make a short check resemble an article, so accept more links only when the page asks the reader to act and its title independently identifies the check. A quotation alone is not enough to pause an entire site.

A required sign-in denies access to the requested content, not to the site. Pausing navigation would prevent the sign-in itself. A login address or an ordinary sign-in form alone is not evidence that content was withheld.
