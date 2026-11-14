# Rebuilding the page in the viewer's browser instead of streaming video

Date: 2026-11-14. Evidence and a recommendation, not requirements.

Context: the handoff view of [#390](https://github.com/grisetio/betake/issues/390), the phone work of [#398](https://github.com/grisetio/betake/issues/398), and the measurements of PR [#460](https://github.com/grisetio/betake/pull/460).

## Question

The user asked whether the view could reproduce, on the viewing device, the content the website gives the browser, so that rendering happens in the viewer's own browser, and how that would go.

That is DOM mirroring, the technique of co-browsing products and of rrweb's live mode. The real tab serialises its DOM and styles and streams every change. The viewer rebuilds the page in a sandboxed frame that runs no page script. Input still travels back and is delivered to the real tab as the same trusted native input as today.

This note asks what mirroring would buy, measured against the latency that remains in the video view, and whether a cheaper step gets most of it.

## What it would gain

- Text stays sharp at any zoom, because the viewer lays the text out itself.
- Scrolling and pinching within content the viewer already holds happen on the viewer, with no round trip.
- An idle page costs almost no bandwidth.

## What the video view costs today

Method: `benchmark/viewbench` on the PR head (14a60231), a headless Chrome viewer against the patched Firefox build, the link shaped in the harness. Phone is a folded Galaxy Fold (475×605 CSS px), desktop is 1440×900. Values are p50 in ms. Each cell is one run unless two values are given; the machine was under load from other work, so read differences under about 15 % as noise. The links are emulated; none of this is from a real phone yet.

Links: Wi-Fi (4 ms round trip), mobile (70 ms, 0.5 % loss), relayed (300 ms, 0.5 % loss), horrible (400 ms, 5 % loss, 400 kbit/s).

### Scrolling, which mirroring would make local

| | Wi-Fi | Mobile | Relayed | Horrible |
|---|---|---|---|---|
| Phone: finger moves to picture moves | 162 | 191 | 512 · 562 | 637–1773 |
| Phone: picture behind the finger while dragging | 152 | 188 | 505 · 548 | 922 |
| Desktop: trackpad scroll to picture moves | 196 | 318 | 450 · 583 | 532 |
| Desktop: picture behind the trackpad | 190 | 300 | 445 · 485 | 595 |
| For comparison, page change to pixels, phone | 58 | 115 | 259 · 283 | 531 |

A local scroll would replace the first four rows with about one display frame, 8–16 ms, for content the viewer already has.

Pinch zoom is already local: the viewer scales and pans the picture itself, as the accepted decision requires ("a phone zooms and pans the picture, never the tab"). Mirroring would add sharpness there, not speed.

### Taps, clicks and typing, which mirroring cannot make local

| | Wi-Fi | Mobile | Relayed | Horrible |
|---|---|---|---|---|
| Phone: tap to visible change, target near the pointer | 329 | 452 | 694 · 699 | 1105 |
| of which the pointer's travel, settle and press | 279 | 336 | 370 · 380 | 352 |
| of which page change to pixels | 58 | 115 | 259 · 283 | 531 |
| Phone: tap to visible change, target far from the pointer | 619 | 686 | 887 · 952 | 1366 |
| Desktop: click to visible change | 119 | 229 | 403 · 431 | 823 |
| Typing, key to visible character (inferred, not measured) | about 60 | about 150 | about 420 | about 730 |

The page decides what a tap or a key does, so the answer must come back from the real tab under any design. Mirroring would replace only the capture, encode, decode and buffering inside "page change to pixels". On Wi-Fi that whole row is 58 ms, of which the viewer's buffer is 12 ms and decoding 2 ms, so the ceiling is a few tens of milliseconds, less whatever serialising and re-laying-out the change costs. On the slower links the row is dominated by the one-way trip, which mirroring does not shorten.

Most of a phone tap is not network at all. Between 50 % and 85 % of a near tap on every link except the horrible one is the pointer travelling to the target, settling and pressing as a person's would. That pacing is a deliberate part of trusted input, and its speed is an open decision on #398.

### Bandwidth

On Wi-Fi the phone view of a page with a running clock received about 300 kbit/s at 55 frames a second. Mirroring would cut that further, but bandwidth is not what limits the view on Wi-Fi or mobile. On the horrible link (400 kbit/s) it would matter.

## What mirroring would cost

1. **The pages handoffs exist for mirror worst.** Captcha and 3-D Secure frames are cross-origin, and canvas, video and closed shadow trees have no DOM to copy. Video would have to stay as the fallback, so both renderers would need to be kept correct, and the fallback would be in use at exactly the moments that matter.
2. **Sub-resources.** Images and fonts behind cookies would have to be fetched by the broker and relayed. Otherwise the site sees a second device on a second address, which the handoff is meant never to show.
3. **Input mapping.** The viewer's layout is not the tab's. A tap would be mapped by element across two layouts that can drift, where today it is mapped by coordinates on one picture with a measured error of about 1 px.
4. **Visibility to the page.** The accepted decision says the handoff must be invisible to the page beyond the user's own input. An in-page mutation observer is the kind of thing a page can detect. In a patched engine the serialiser could instead run in privileged code the page cannot see, so this cost is smaller for betake than for a co-browsing product, but it is engine work.
5. **More than pixels leaves the machine.** A DOM carries hidden fields, tokens in attributes and text that is not on screen. The video sends only what a person at the screen would see. A mirror would need a filter with a defined policy, and a mistake in it leaks authenticated page data.
6. **Hostile markup on the viewer.** The viewer would lay out a third party's HTML and CSS inside the handoff page. Even without scripts, CSS can fetch URLs and markup can imitate the page's own controls. Today the viewer receives inert pixels.
7. **Content that loads on scroll.** Feeds and long lists load as the real tab scrolls, so the viewer's local scroll would run into content that needs a round trip anyway.

## The industry's path

Not re-verified for this note: Cloudflare's browser isolation streams the browser's draw commands rather than a DOM (it calls this Network Vector Rendering), and presented DOM reconstruction as the less faithful and less safe approach when it announced that design. The equivalent for Firefox would be a WebRender-to-web renderer, a project the size of an engine component.

## Two cheaper steps toward the same gain

**Find the time on the scroll path that is not network.** On Wi-Fi the phone's scroll input reaches the page in 14 ms and a page change reaches the viewer in 58 ms, yet the picture starts moving 162 ms after the finger. About 90 ms is spent between the page receiving the scroll and the scrolled frame leaving, and a notched desktop wheel takes 200–440 ms. That time is paid on every link and by every viewer. Where it goes is not yet measured; scroll smoothing in the engine and the wait for a page's own scroll listeners are the candidates.

**Predict the scroll on the picture.** The viewer would shift the picture with the finger at once and take the shift back when the frame carrying that scroll arrives. The view already sends per-frame geometry keyed by frame, so a scroll offset can ride with it. This keeps the accepted decision intact, since only the picture moves. Its limits:

- The strip the scroll uncovers stays empty until its frames arrive. At a moderate drag of 600 CSS px a second, arithmetic from the measured lag gives a strip of about 90 px on Wi-Fi (15 % of the phone's view), 115 px on mobile, 315 px on the relayed link (half the view) and 550 px on the horrible one.
- The viewer cannot know in advance what a drag will scroll: the document, an inner list, a map, or nothing. A wrong guess has to snap back.
- Fixed headers move with the picture and jump back.

So prediction gives the feeling of an immediate response on every link, and gives readable new content sooner on none. It pays best where the lag is already short.

## Recommendation

Do not build DOM mirroring now, and do not plan for it.

- The largest remaining delays, pointer pacing and the round trip of a tap or a key, are ones it cannot touch.
- Its one clear latency gain, scrolling, can be had more cheaply, first by removing the 90 ms that is not network and then, if scrolling still feels late, by a time-boxed prediction experiment measured with the existing harness plus two new measures: how much empty strip is shown for how long, and how often a prediction is taken back.
- It needs the video view as a fallback on the pages handoffs are for, and it widens what leaves the machine and what the viewer must trust.

Revisit it only if all of these hold: the measured work and the scroll steps are done; what the user still reports is blurred text when zoomed on mostly-text pages, or data use on a metered link; and sending the settled still at a higher resolution for the zoomed region has been tried and is not enough. Even then the first design to cost is engine-side serialisation of text runs for the visible region, not a full mirror.
