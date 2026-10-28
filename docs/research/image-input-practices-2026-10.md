# Vendor guidance on image input, checked against `look`, October 2026

Date: 2026-10-28. Evidence and recommendations, not requirements.

This report compares what Anthropic and OpenAI currently publish about giving images to their models with how `look` builds its image at `50e4c83`. It covers only guidance that applies to the current frontier lines: Claude Fable 5.1, Opus 5.5, Sonnet 5.5 and Haiku 5.5, and GPT-6 Astra, GPT-6.1 Sol, GPT-6.1 Terra and GPT-6 Luna. Older guidance is listed separately where newer pages supersede it.

## Sources

All pages were fetched on 2026-10-28 through live-web, signed out.

| Vendor | Page | URL |
| --- | --- | --- |
| Anthropic | Vision | https://platform.claude.com/docs/en/build-with-claude/vision |
| Anthropic | Coordinates and bounding boxes | https://platform.claude.com/docs/en/build-with-claude/vision-coordinates |
| Anthropic | Computer use tool (`computer_toolset_20260801`) | https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool |
| Anthropic | Browser use tool (`browser_toolset_20260801`) | https://platform.claude.com/docs/en/agents-and-tools/tool-use/browser-use-tool |
| Anthropic | Prompting Claude Opus 5.5 | https://platform.claude.com/docs/en/build-with-claude/prompt-engineering/prompting-claude-opus-5-5 |
| Anthropic | Prompting best practices | https://platform.claude.com/docs/en/build-with-claude/prompt-engineering/claude-prompting-best-practices |
| Anthropic | Handle tool calls | https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls |
| Anthropic | Models overview | https://platform.claude.com/docs/en/models/overview |
| OpenAI | Images and vision | https://developers.openai.com/api/docs/guides/images-vision |
| OpenAI | Image input cost calculator | https://developers.openai.com/api/docs/guides/image-cost-calculator |
| OpenAI | Computer use | https://developers.openai.com/api/docs/guides/tools-computer-use |
| OpenAI | Computer use integration recipes | https://developers.openai.com/api/docs/guides/tools-computer-use-integration |
| OpenAI | Browser and desktop drivers | https://developers.openai.com/api/docs/guides/tools-computer-use-sdk-drivers |
| OpenAI | Function calling | https://developers.openai.com/api/docs/guides/function-calling |
| OpenAI | Using GPT-6 | https://developers.openai.com/api/docs/guides/latest-model |
| OpenAI | Models | https://developers.openai.com/api/docs/models |

Harness behaviour was read from the installed Pi 1.4.0 (`@earendil-works/pi-coding-agent`, Homebrew Cellar build): `dist/utils/image-resize-core.js`, `dist/core/tools/read.js`, `dist/utils/tool-result-images.js`, the bundled `pi-ai` `api/openai-responses-shared.js`, and `providers/data/*.json`. Claude Code 2.1.312 ships as a compiled binary, and its Read tool's image handling was not verified.

## What `look` does

From the code at `50e4c83`:

- The driver captures the viewport, or the ref's visible box, in CSS pixels (`scale="css"`), so the device pixel ratio does not enter the image.
- `mark_view` scales the capture down, never up, so its long edge is at most `LOOK_MAX_EDGE`. It uses LANCZOS and encodes a lossless, optimized PNG.
- Marks are drawn after the resize, so their size in the delivered image is fixed: a 2 px magenta outline and a yellow tag with 13 px black text.
- The image is written to a file and only the path is printed. `--json` also returns its width and height.
- Points from `--at`, `--from`, `--to` and `--by` are pixels of the latest look image and are mapped back by one factor, page width over image width.
- The agent views the image through its harness's read tool, so the model receives it as an image inside a tool result.

## 1. Size, resolution and token cost

**Anthropic.** Claude counts 28×28-pixel patches: ⌈width/28⌉ × ⌈height/28⌉ visual tokens. Claude 4.7 and later, which includes every current model, are on the high-resolution tier: 2,576 px long edge and 4,784 visual tokens. Older models are on the standard tier, with 1,568 px and 1,568 tokens. Claude finds the largest aspect-preserving size that meets both limits and then pads the bottom and right edges to a multiple of 28. The token limit, not the edge limit, usually decides the size. Ordinary image blocks that exceed a limit are downscaled on the server. Toolset screenshots are rejected instead, and any image block can opt into rejection with `"oversized_image": "error"`. The hard limit is 8,000 px. Once a request holds more than 20 images, including images inside earlier `tool_result` blocks, each image must also fit a stricter per-side limit, and the docs advise keeping both sides at 2,000 px or less. The computer use page recommends 1280×800 or 1366×768 for web applications, warns against going above 1920×1080, and estimates 1,000 to 1,800 input tokens per screenshot. Both vendors' guides say high-resolution images help on dense inputs. Both also tell developers to downsample when they do not need that fidelity, and to resize before upload so coordinates stay simple.

**OpenAI.** Current models count 32×32-pixel patches, then multiply by 1.2 for every GPT-6 and GPT-5.x model in the table. `detail` decides the resizing. `low` fits within 512×512. `high` allows 2,500 patches. `original` keeps the image's own size up to 65,535 px per side. On `gpt-6-astra` and the `gpt-5.6` family, `auto` means `original`. A request is rejected, not resized, if one image still needs more than 30,000 patches. The table does not list `gpt-6.1-sol`, `gpt-6.1-terra` or `gpt-6-luna`, so their exact `auto` behaviour is undocumented. The images guide says to resize coordinate-sensitive images to fit the limits before sending them and to map the coordinates back afterwards.

**Cost of a `look` image.** These are computed from the published formulas.

| Image | Claude, current models | Claude, standard tier (older models) | OpenAI patches | OpenAI tokens (×1.2) | Resized by either vendor? |
| --- | --- | --- | --- | --- | --- |
| 1280×720 | 1,196 | 1,196 | 920 | 1,104 | No |
| 1280×800 | 1,334 | 1,334 | 1,000 | 1,200 | No |
| 1280×1280 (square element crop) | 2,116 | over budget, resized | 1,600 | 1,920 | Only on the standard tier |
| 1440×900 | 1,716 | over budget, resized | 1,305 | 1,566 | Only on the standard tier |
| 1600×900 | 1,914 | over budget, resized | 1,450 | 1,740 | Only on the standard tier |

**Reading.** An image with a 1280 px long edge is never resized on the server by any current model of either vendor, whatever its aspect ratio. This holds at OpenAI's `high`, `original` and `auto` detail levels. The only exception is `low`, which Pi does not send. Coordinates read off the image are therefore pixels of the file live-web saved. The 1280 px edge also stays under the 2,000 px per-side limit that Anthropic applies once a session passes 20 images, and long `look` sessions reach that count. The value lies inside Anthropic's recommended range for web applications. It is somewhat below the range that OpenAI's integration guide reports as strong, 1440×900 and 1600×900. That guide also uses a 1440×900 Playwright viewport in its example runtime.

The cost of the cap is legibility. A 1920 px wide viewport is shrunk to two thirds of its size, so 12 px body text arrives at about 8 px. Both vendors answer this with a zoom step rather than a larger whole-screen image, which is covered in section 6.

## 2. Coordinates

**Anthropic.** Claude returns absolute pixel coordinates in the image it processed, with the origin at the top left. That image is the resized one, never the padded one. The toolsets take no display dimensions: coordinates are pixels of the screenshots the application returns, and the browser tool infers the viewport from them. For that reason the browser tool's docs say to keep screenshots one consistent size. A zoom does not change the frame. After a zoom, Claude still answers in full-screenshot pixels. The guidance is to pre-resize, keep the scale factor, scale each axis linearly, and clamp coordinates to the image before rescaling. On Retina displays the device pixel ratio must also be accounted for. If clicks are offset in one direction, the scaling is wrong. If they land near the target but miss, the target is small, so use zoom or crop.

**OpenAI.** Computer use coordinates are pixels of the screenshot. The drivers guide gives the mapping directly: an 800×600 screenshot of a 1600×1200 display means doubling both coordinates, and a crop's offset is added after scaling. Browser driver pointer methods use CSS pixels of the full visible page, even after a zoom. For coordinate work the guide recommends `detail: "original"` and says to avoid `high` and `low`.

**Normalized coordinates.** Neither vendor's current pages describe a normalized output space for these models. Both return pixels of the image as received.

**Reading.** `look` follows the pixel model both vendors describe. It captures in CSS pixels, keeps one scale factor, and maps points back by that factor. It does not depend on server-side resizing, because none happens at 1280 px. The single factor is taken from the width. Rounding the height can move a y coordinate by under one page pixel, which does not matter. One design point differs from both vendors. In their tools, coordinates always refer to the full viewport, even after a zoom. In live-web, `--at` and `--by` are pixels of whichever `look @REF` image came last, so the same numbers mean different places in different crops. The CLI help states this. The vendors' choice of a single, stable frame suggests the per-crop frame is worth watching in benchmark runs.

## 3. Format

**Anthropic.** JPEG, PNG, GIF (first frame only) and WebP are accepted. The vision guide warns that lossy JPEG or WebP introduces artifacts that hurt performance, that repeated compression makes this worse, and that heavy JPEG compression can make text hard to read. The computer use page allows base64 PNG or JPEG and suggests compressing large screenshots for speed.

**OpenAI.** PNG, JPEG, WebP and non-animated GIF are accepted. Neither the images guide nor the computer use guide discusses compression quality. Its own capture examples use `page.screenshot(type="png")`.

**Pi.** `read` sends an image unchanged when both sides are at most 2,000 px and its base64 form is under 4.5 MB. Otherwise it resizes the image and keeps whichever is smaller, PNG or JPEG at quality 80 and below. It shrinks further if needed and adds a text note when it does.

**Reading.** Lossless PNG at 1280 px matches both vendors and avoids the JPEG text loss Anthropic warns about. A 1280 px PNG is far below Pi's byte threshold for ordinary pages. A capture dense with photographs could pass it, and Pi would then send a JPEG. The size would not change unless JPEG also failed the byte limit.

## 4. Set-of-marks and drawn annotations

Neither vendor's current documentation recommends drawn labels or overlays, and neither advises against them. Neither gives guidance on label size or contrast. The design both vendors publish for browsers is different. Their browser toolsets issue element references from the accessibility tree, as text. They return clean screenshots and use coordinates for content the tree does not describe: canvases, cross-origin iframes, virtualized lists. Anthropic's browser tool docs recommend references wherever the tree is usable, because references survive layout shifts. They also suggest reading the tree before taking a screenshot, since the tree is often cheaper.

The published evidence for drawn marks is the Set-of-Mark paper (arXiv 2310.11441, October 2023), measured on GPT-4V. It predates every current model, so its gains should not be assumed for them. Anthropic's Opus 5.5 guide says the model reads screenshots much better than Opus 5 did without scaffolding, and it suggests re-testing scaffolding built for visual inputs on earlier models.

Local evidence points both ways. `visual-baseline-2026-10.md` shows marks working: agents clicked unnamed swatches and tiles through refs that exist only as marks. `fastfolio-visual-2026-10.md` shows them failing on dense controls: on seven 26 px toolbar icons, the 13 px tags covered the neighbouring controls, and the image could not show which icon a ref belonged to. The tags are black on yellow, a contrast ratio of about 15:1, so contrast is not the problem. Crowding and occlusion are. Marks also draw over the content `look` exists to show, such as colours, chart values and canvases. Neither vendor's tools ever draw over their screenshots.

## 5. Prompt placement, multiple images and `detail`

**Anthropic.** For computer use, the docs say to put the instruction text before the screenshot in a turn, because a target description read before the image improves click accuracy. The vision guide says to give each of several images a short text label, such as "Image 1:", and says Claude can still see images from earlier turns. API requests accept up to 600 images, or 100 on models with a 200k-token context window. Images inside `tool_result` blocks count toward the more-than-20 rule. With Fable 5.1 and the 5.5 models, the computer use page advises against removing old screenshots on the client, because that invalidates later thinking blocks. It suggests server-side tool-result clearing instead.

**OpenAI.** An image can go in a user message or, as an array of `input_image` items, in a `function_call_output`. Use `detail: "original"` for computer use, OCR and small objects, and avoid `high` and `low` for computer use. `auto` is the default, and on the documented current models it behaves like `original`. Small text should be enlarged. Images are billed and count toward TPM limits.

**Pi.** Pi sends every image, whether in a tool result or a user message, with `detail: "auto"`. For `gpt-6-astra` that is `original`. For `gpt-6.1-sol`, the model in live-web's benchmarks, the docs do not say. It makes no difference for `look`: even under `high`'s 2,500-patch budget, a 1280 px image is not resized.

**Reading.** When an agent reads the image as a tool result, it has just written its own target description in its reasoning and tool call. That gives the order Anthropic recommends: text first, then the image. live-web does not control what goes beside the image. Its own output, a path, arrives in the earlier tool result. Plain output reports neither the image's size nor the frame its points use.

## 6. Viewing through a file-read tool, and zoom

Both vendors accept images inside tool results: Anthropic's `tool_result` content blocks, and OpenAI's `function_call_output` arrays. A file-read tool therefore delivers the same thing as a native screenshot tool, with one more process involved. The harness, not live-web, chooses resizing, format and `detail`. For Pi this is harmless at 1280 px. For Claude Code it was not verified, but the Anthropic API resizes ordinary image blocks only when they exceed the limits above, which a 1280 px image does not.

Both vendors pair whole-viewport screenshots with a zoom step for small text and small controls:

- Anthropic's browser tool `zoom` returns "a cropped, upscaled image of region". The computer tool's `zoom` scales the crop "to fit within your usual screenshot dimensions". The Opus 5.5 guide says crop and zoom tools still add accuracy on the densest inputs, and the general best-practices page cites consistent gains from a crop tool.
- OpenAI's browser drivers expose `zoom` the same way, and its vision guide lists "enlarge text within the image" as the remedy for small text.

`look @REF` is live-web's equivalent, but it only ever scales down. A 300×40 toolbar crop arrives at 300×40, with the same 13 px tags as a full view. That is the Fastfolio failure.

## Superseded guidance

These sources are older than the current pages and should not be used for current models:

- **Anthropic's area-based token estimate**, about width × height / 750, with a ~1.15 MP and 1,568 px recommendation. The 28 px patch formula and, for Claude 4.7 and later, the 2,576 px / 4,784-token tier replace it. The 1,568 limits now apply only to models before 4.7.
- **Anthropic's `computer_20251124` and earlier tools**, with `display_width_px` and `display_height_px` and XGA or WXGA scaling advice. `computer_toolset_20260801` rejects those fields, and Claude 5.5 models on the Claude API accept only the toolset. Toolset screenshots are rejected when oversized, not downscaled.
- **Anthropic's older advice to put images before text.** The current vision guide no longer contains it, and the computer use page recommends the opposite order for click accuracy.
- **OpenAI's 512 px tile pricing** (base plus per-tile tokens, with the shortest side scaled to 768 px). It still applies to `gpt-5.1`, `gpt-4.1` and `gpt-4o`, not to the GPT-6 or GPT-5.4+ models, which use 32 px patches and `original` detail.
- **OpenAI's `computer-use-preview` integration** and its fixed display sizes. The GA computer tool and the browser drivers replace it.
- **Set-of-Mark results for GPT-4V** (2023), which were measured on models three or more generations old.

## Findings

Ranked by impact on agents using `look`.

1. **live-web should enlarge small `look @REF` crops**, for example up to the same long-edge cap, and map points back by the same factor it already stores. Both vendors' zoom tools enlarge the region to normal screenshot size, OpenAI says to enlarge small text, and Anthropic reports accuracy gains from zooming. The Fastfolio test failed because small controls stayed small under fixed 13 px tags. `mark_view` currently forbids any scale factor above 1.
2. **live-web is consistent with both vendors on coordinates.** It captures in CSS pixels, applies one known scale factor, and uses an image size neither vendor resizes on the server. Points the agent reads off the image are therefore pixels of the saved file, which is what both vendors' guidance requires.
3. **live-web is consistent with both vendors on the 1280 px cap.** It sits in Anthropic's recommended web range, below every current model's resize threshold at OpenAI's `high`, `original` and `auto` detail, and under Anthropic's 2,000 px limit for sessions with more than 20 images. OpenAI's reported strong results at 1440×900 and 1600×900 make a modest increase worth a benchmark trial. The evidence does not justify changing the cap untested, and 1440×900 and 1600×900 cost about 30 and 45 percent more tokens per look than 1280×800.
4. **live-web should consider an unmarked `look`, or tags that avoid covering their targets on dense controls.** Neither vendor draws on its screenshots: both pair text references with clean images. The SoM evidence is from GPT-4V, and local tests show tags hiding the controls they label. Marks remain the only handle on unnamed controls, so the case is for an option, not for removing them.
5. **live-web should consider printing the image size and its coordinate frame in plain `look` output.** Anthropic infers the frame from the images and recommends one consistent size. live-web's `--at` frame changes with each `look @REF`, and plain output gives only a path. Anthropic also recommends text before the image, and a short caption puts the frame in front of the agent before it reads the file.
6. **live-web is consistent with both vendors on format.** Lossless PNG avoids the JPEG text artifacts Anthropic warns about, and it is what OpenAI's capture examples use.
7. **live-web is consistent with both vendors on tool-result delivery.** Both APIs accept images in tool results, and Pi passes a 1280 px PNG through unchanged with `detail: "auto"`. Whether `gpt-6.1-sol` treats `auto` as `original` is undocumented, but at 1280 px it does not change the image. Claude Code's Read tool remains unverified.
