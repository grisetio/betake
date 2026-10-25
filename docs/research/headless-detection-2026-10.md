# Headless Camoufox detectability

Date: 2026-10-25. Evidence, not requirements.

| Component | Identifier |
| --- | --- |
| live-web | `71356d0` (launch path unchanged by later commits) |
| Camoufox browser | 152.0.4-beta.30 (`5d06ec1629ac7843508f1e683f83e404fde8db76`) |
| Gecko source reference | `FIREFOX_152_0_4_RELEASE` (`d4faced9e237d6431856c0873cb035cbbc25817b`) |
| Python camoufox / Playwright | 0.5.6 / 1.62.0 |
| Host | macOS arm64, built-in 2x XDR display |

## Method

- Modes:
  - `headed`: the production launch options.
  - `headless`: the same generated options with only the headless flag flipped, which isolates the effect of Gecko headless.
  - `headless-prod`: the production launch call with `headless=True`.
- Two identities (A and B), three launches per mode per identity, fresh disposable profiles, add-ons disabled.
- A loopback fixture collected 509 main-world fingerprint fields, an input-event trace, and the TLS ClientHello.
- Public diagnostic pages: CreepJS, bot.sannysoft.com, BrowserScan and pixelscan, three rounds per mode. No real targets.

## Answer

Partly. Nothing labels the browser as headless. `webdriver`, focus, visibility, `isTrusted`, WebGL strings and parameters, request headers and the TLS ClientHello were identical across modes. Juggler forces focus and active state (Camoufox `additions/juggler/content/main.js:71-73`), and Camoufox has no headless-specific patch.

Gecko's headless screen does present a different display than the headed window on this host. It also changes WebGPU availability.

## Consistent mode differences

Headed values come first, headless second. Every difference held for both identities in all launches.

| Difference | Cause | Mitigation without patching Camoufox |
| --- | --- | --- |
| DPR 2 → 1, resolution media queries | `HeadlessScreenHelper.cpp:34-36` default scale | `layout.css.devPixelsPerPx=2.0`; tested, matched headed in 2/2 launch pairs |
| Text metrics, font widths, canvas imageData hash, blob size | Follow from the scale | Same pref; tested, matched |
| Wheel `deltaY` 60 → 120 for the same `mouse.wheel(0,120)` | Scale | Same pref; tested, matched |
| Colour depth 10 → 8 bits, `video-dynamic-range: high` true → false | Headless screen hard-codes 24-bit and `IsHDR::No` | None found; untested whether a `screen.colorDepth` spoof keeps reports consistent |
| `mozInnerScreenY` 84.5 → 53, event `screenY - clientY` 85 → 53, inner height off by 1-2 px | No window server or menu bar | No config key found |
| WebGPU adapter → `null` | GPU process and compositing disabled in headless (`gfxPlatform.cpp:2535-2581`, `3332-3347`) | `dom.webgpu.allow-in-parent=true` had no effect; `dom.webgpu.enabled=false` is untested |
| `headless-prod` screen and viewport become the identity's stored size instead of the real 1512x982 | `camoufox/utils.py:835-836` clamps only when headed | Explicit `screen.*` and `window.*` config keys; untested |
| `mousemove` spacing 28-144 ms → 0-3 ms | Headed paces on frames | Driver-side pacing |

`virtual` headless is Linux-only (`virtdisplay.py:194-196`).

## Diagnostic pages

| Page | headed | headless | headless-prod |
| --- | --- | --- | --- |
| CreepJS like-headless / headless / stealth | 6% / 0% / 0% | 6% / 0% / 0% | 6% / 0% / 0% |
| sannysoft failed rows | 1 (`Chrome (New)`) | 1 | 1 |
| sannysoft Fingerprint Scanner block | missing (enumerateDevices hang) | 20/20 ok | 20/20 ok |
| BrowserScan | Normal | Normal | Normal |
| pixelscan | human, all Clear | same | same |

## Findings independent of mode

- Headed `navigator.mediaDevices.enumerateDevices()` never resolved within 30 s, while headless resolved in 45 ms. This explains the missing sannysoft and CreepJS sections in headed mode.
- Production regenerates the font list (23-48 of 100 probed present) and speech voices (85-151) on every launch, headed included.
- `canvas.dataUrlHash` changed on every launch although the identity pins `canvas:seed`.
- `window.screenY` is spoofed to 0, but event `screenY` is not.
- rAF ran at about 10 Hz in both modes.

## Field classification

| Class | Fields |
| --- | --- |
| Identical | 449 |
| Mode-constant | 31 |
| Mode-constant for one identity only | 2 |
| Mode-conditional (canvas imageData hash, canvas blob size, font widths hash) | 3 |
| Per-launch random | 4 |
| Timing noise | 17 |
| Non-deterministic | 3 |

## Limits

- Fresh profiles, one host, one display and one egress, with add-ons disabled.
- No real targets and no logged-in profiles.
- Camoufox's canvas-noise code is closed and was not reviewed.
- Not determined:
  - the cause of the enumerateDevices hang, of the 10 Hz rAF rate, and of the null WebGPU adapter under `allow-in-parent`;
  - whether the WebGL rasteriser underneath the spoofed strings differs between modes.
