# Finding clickables that have no ref

Date: 2026-10-28. Evidence, not requirements.

| Component | Identifier |
| --- | --- |
| live-web | `20b6a7f` (clickable scan unchanged since `60b9a57`) |
| Camoufox browser | 156.0.1-beta.36 (Nix store build used by the installed broker) |
| Juggler source | `chrome/juggler/content/` extracted from that build's `omni.ja` |
| Python camoufox / Playwright | 0.5.8 / 1.62.0 |

## Method

- Read the Juggler sources shipped in the pinned build, Playwright's injected script (`driver/package/lib/coreBundle.js`), and Gecko's `EventListenerManager.cpp` on Searchfox.
- Lab page, loaded from a file, that counted calls to page-patched `getComputedStyle`, `elementFromPoint`, `createTreeWalker` and `getBoundingClientRect`. It also counted MutationObserver records and getter reads on a React-style expando. It had one click listener added with `addEventListener`, one delegated listener, an open shadow root, a closed shadow root, and a same-origin iframe.
- `live-web look` from this branch against an isolated broker (fresh profile, the installed uBlock Origin and Consent-O-Matic add-ons) on six sites. Images were read by eye, and every visibly clickable thing without a mark was classified.
- A separate lab Camoufox session with `forceScopeAccess` was used for diagnostics only. It walked the composed tree and recorded each element's own listener presence (`hasListenersFor`) and framework expandos. Then it applied the same visibility, size, occlusion and ref-containment rules as the shipped scan. This session never touched the user's accounts.
- The installed broker, which is signed in, was used only for a read-only snapshot of the user's own portfolio editor.

## How the scan runs today

With `main_world_eval=False`, `page.evaluate` runs in a per-document `Cu.Sandbox` that has an expanded principal over the page window and `wantXrays: true` (`FrameTree.js:583-591`, `:702-725`). It does not run in the page's world. The `mw:` main-world path is refused unless `allowMainWorld` is set (`Runtime.js:369-388`).

Lab results in that world:

| Check | Result |
| --- | --- |
| Page globals (`window.__probe`) | Not visible |
| Page-patched `getComputedStyle`, `Document.prototype.elementFromPoint`, `createTreeWalker`, `Element.prototype.getBoundingClientRect` | 0 calls reached the page's wrappers |
| MutationObserver records caused by the scan, including a ref expando set on a node | 0 |
| Expandos on DOM nodes (`__reactProps$…`) through the Xray | Not visible |
| The same expandos through `element.wrappedJSObject` | Visible. Reading keys and own data descriptors fired 0 page getters |
| `element.shadowRoot` | Open roots are visible. Closed roots return `null` |
| `openOrClosedShadowRoot`, `ChromeUtils`, `InspectorUtils` | Undefined |

The scan's only page-observable effect is main-thread time. Style and layout flushes and the synchronous walk delay page tasks. Playwright's AI snapshot, which live-web already takes for every observation, performs the same kinds of calls over the whole tree (`computeBox` calls `getComputedStyle` and `getBoundingClientRect` per element, and refs require hit-tests). The scan adds a small amount of that same work and no new kind of signal. Measured walks, including the heavier diagnostic per-element work: 2-18 ms on pages with under 2,000 elements, 106 ms on Home Assistant (1,870 elements in 485 shadow roots), and 172-197 ms on Reddit (about 10,000 elements). The AI snapshot itself took 144 ms on Home Assistant.

## Signals for handlers without visible signs

| Option | Reachable from live-web without patching Camoufox | Page-visible effect | Verdict |
| --- | --- | --- | --- |
| `nsIEventListenerService` (`hasListenersFor`, `getListenerInfoFor`) | Only after setting the Camoufox config key `forceScopeAccess`. The default world then runs with the system principal (`FrameTree.js:540-560`). Its `Components` exposes no interfaces, but the DevTools loader's globals do: `ChromeUtils.importESModule('resource://devtools/shared/loader/Loader.sys.mjs').loader.loader.globals.Services.els`. Verified on the lab page: it reports element-level `click` listeners and finds nothing on delegated children | None for `hasListenersFor`. `getListenerInfoFor` compiles string handlers from `on*` attributes (`EventListenerManager::GetListenerInfo`), so a page's own broken inline handler would throw early | **Risky.** It is not observable, but every live-web evaluate would then run with the system principal. That covers article extraction, value reads and all the others. The comment in Juggler calls this "the point and the risk". It also relies on an undocumented key whose stated purpose is a shadow-root bypass |
| Accessibility "click" action (Gecko `ActionCount`/`ActionNameAt`) | No. Juggler's `Accessibility.getFullAXTree` returns role, name and states only, with no actions (`PageAgent.js:647-770`). Playwright 1.62 no longer calls it, and Python Playwright has no `page.accessibility`. A system-principal world could reach `nsIAccessibilityService`, but that starts Gecko accessibility for the whole content process, at persistent CPU and memory cost | None known | **Impossible** through Playwright. Through `forceScopeAccess` it is risky and strictly worse than the listener service. React delegation would make every node a "click ancestor" anyway |
| Playwright aria snapshot | Already taken. AI mode renders `[cursor=pointer]` on the outermost pointer node of each ref'd subtree, crossing open shadow roots and frames. live-web parses the marker and drops it (`camoufox_driver.py:1051`, `:1108`) | None new | **Safe**, but incomplete. A pointer `generic` that collapses into a non-pointer parent loses the cue. The Home Assistant Temperature card was lost this way. The snapshot carries no handler data |
| Framework expandos via `wrappedJSObject` (React `__reactProps$*.onClick` and friends, Svelte 5 `__click`, Solid `$$click`, Vue 3 `_vei`) | Yes, from the default world. Verified | No page code runs when only own data descriptors are read. A page-defined accessor would run if read through `[[Get]]`, and a Proxy props object would see descriptor traps. Neither occurs in React's own objects | **Low risk** if reads stay descriptor-only. Value in this sample: no correct hits (see below) |
| `onclick` attribute, focusable `tabindex`, pointer, grab or move cursor (shipped) | Yes | None new | **Safe** |

DevTools' own `EventCollector` should not be reused. Its jQuery collectors call page functions, and its React collector handles only React 15 and 16.

Delegation is the structural limit. React 17+, Svelte 5 and Solid attach one listener to a root, so element-level listener data finds the root and nothing under it. For those frameworks, only expandos identify the target. Vue, Angular, Lit, Preact, Stimulus and direct jQuery bindings attach listeners to each element.

## Iframes and shadow roots

**Iframes.** The snapshot already descends through iframe refs into Playwright frames, and refs keep their frame as `scope` (`_find_exact`, `_resolve_observation_frame`). `capture_view` passes only main-frame marks to the scan (`mark.scope in (None, page)`), and the scan runs on `page` only. A handle can only be passed to evaluate in the context that created it, so the extension is one scan per frame scope, with that frame's marks. Lab check: Playwright's `bounding_box()` on an element inside an iframe already returns main-viewport coordinates ((18, 160) for a frame-local (8, 8)). Mapping therefore costs either one protocol call per found element, or one per frame: the iframe's box plus `clientLeft`/`clientTop`. A hit inside the frame is not enough. Each candidate's point must also be clipped to the iframe's visible rectangle, and the parent must be checked to have the iframe topmost at that point. The parent's `_UNCOVERED_SCRIPT` on the iframe element does the second check. Cross-origin frames work the same way. The pinned prefs set `fission.webContentIsolationStrategy` to 0, and Playwright exposes cross-origin frames as ordinary frames either way. Cost: one extra evaluate round trip per visible frame. In this sample, Reddit's four cross-origin frames and the YouTube API page's three held no unmarked clickables.

**Open shadow roots.** The scan's `TreeWalker` does not enter `element.shadowRoot`, and it needs to. Three helpers in the scan use light-DOM relations and need shadow-aware versions:
- `pointer(element.parentElement)`: the composed parent is `assignedSlot`, `parentElement` or `parentNode.host`.
- `Node.contains` does not cross shadow boundaries, so the containment checks against marks and earlier finds need a composed `contains`.
- `document.elementFromPoint` retargets to the host. `_UNCOVERED_SCRIPT` already uses `getRootNode().elementFromPoint`.

The 20,000-element budget then covers more nodes. Reddit's composed tree has about 10,000.

**Closed shadow roots.** They are unreachable from the default world. With `forceScopeAccess` they are reachable through `openOrClosedShadowRoot`, or Camoufox's `shadowRootUnl`. Filter out UA widgets with `isUAWidget()` and SVG `<use>`: before that filter, OSM showed 97 "closed" roots, all of them Gecko's own. After filtering, no sampled site had an author closed root. Clicking inside one through a handle would also fail Playwright's hit-target check, which only follows open roots.

## Prevalence

`look` images, isolated broker, fresh profile:

| Site | Marks | Visible clickables without a mark | Cause |
| --- | --- | --- | --- |
| Tesla Model 3 configurator | 20 | 2: the Rear-Wheel Drive and Premium trim cards | Other: a visually hidden native radio behind a styled card. The snapshot lists it as a `[no-ref]` radio, and the card gets no mark. The page's 16 trim, paint, wheel, FSD and accessory choices are all `[no-ref]` in the same way |
| OpenStreetMap | 39 | 0 | The map is tile pixels, not elements |
| Excalidraw | 28 | 0 | The drawing surface is a canvas |
| Reddit subreddit (967-1,205 open shadow roots, 4 cross-origin frames) | 34 | 0 | The third highlight card sits under the cookie dialog and is correctly omitted |
| Home Assistant demo (Lit, 485 open shadow roots) | 67 | 1: the Temperature sensor card | Open shadow root. The card has a pointer cursor and `tabindex=0`, and the shipped rules would find it |
| fastfol.io | 8 | 0 | The isolated profile was signed out, so this is the login page |
| **Total** | **196** | **3** | handler only 0, iframe 0, open shadow 1, closed shadow 0, other 2 |

Not checked: the signed-in fastfol.io editor. A read-only snapshot through the signed-in broker showed a promotional dialog over it. 45 controls behind the dialog correctly had no ref. I did not close the dialog, because dismissing it might persist on the account.

The diagnostic flagged 24 elements as listener-only or framework-only:
- Excalidraw: 2 disabled native buttons.
- Home Assistant: 10 section headings with a listener and no affordance. These are false positives.
- Reddit: 2 wrappers of sign-in buttons the snapshot already refs, and 1 `slot` I did not verify.
- fastfol.io: 2 React labels of inputs that already have refs.
- Tesla: 7 spans and an `h1`, never confirmed. Two are text inside a missed trim card.

None was a confirmed clickable that would otherwise go unmarked. On these sites, listener presence mostly marks analytics, tooltip and focus wiring.

My third Tesla load in about ten minutes, from a fresh lab profile without add-ons, returned a 173 px-tall document instead of the configurator. I did not retry. Repeated research loads on Tesla should be avoided.

## Recommendations

Ranked by benefit against detection risk and cost:

1. **Mark the visible label of a hidden native control.** For each radio or checkbox that has no visible box, take its first label in `input.labels`, falling back to its `label` ancestor. When that label is visible, topmost and contains no other enabled control, add it as a clickable whose target is the label. A real click on a label activates its control natively. This adds no new page-visible signal, costs nothing extra, and fixes the largest class in the sample: every configurator choice on Tesla.
2. **Enter open shadow roots in the scan.** Use composed parent, `contains` and hit-test helpers. There is no new signal, the change is small, and it fixes the Home Assistant miss. Watch the budget on shadow-heavy pages.
3. **Scan each visible frame scope that the snapshot already reaches.** Use one evaluate per frame, with the frame offset and clip, and check in the parent that the iframe is topmost. There is no new signal and the cost is moderate. No sampled site needed it, so it should wait for an observed miss.
4. **Keep Playwright's `[cursor=pointer]` marker** as a cheap cross-check. It is free and already crosses frames and open roots, but generic collapse drops it, so it cannot replace the scan.
5. **Do not adopt listener or expando signals now.** Expandos are low risk but produced no correct hits in this sample. The listener service needs `forceScopeAccess`, which raises the privilege of every evaluate in exchange for a signal that was mostly noise here. Revisit both only after an observed miss that neither of the first two changes can fix. Under a live-web-owned CDP driver, `DOMDebugger.getEventListeners` and pierced `DOM.getDocument` provide listener data and closed roots without page script. Delegated frameworks would still need expandos.
6. **Closed shadow roots and canvas or map surfaces** are out of reach for an element scan. None of the sampled misses was in a closed root.
