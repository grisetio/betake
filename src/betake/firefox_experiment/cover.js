"use strict";

var betakeCover =
  typeof betakeCover === "object"
    ? betakeCover
    : (() => {
        const SCROLLABLE = new Set(["auto", "scroll", "overlay"]);
        const LOCKED = new Set(["hidden", "clip"]);
        const FRAME_NAMES = ["iframe", "frame", "object", "embed"];
        const FIXED_CONTAINMENT = /\b(layout|paint|strict|content)\b/;
        const FIXED_WILL_CHANGE = /\b(transform|perspective|filter|translate|rotate|scale)\b/;
        const LIFTED = new Set(["fixed", "sticky", "absolute"]);
        const UNPAINTED = new Set(["none", "normal"]);
        const POPUP_ROLES = new Set([
          "alertdialog",
          "dialog",
          "listbox",
          "menu",
          "tooltip",
          "tree",
        ]);
        const POPUPS =
          "dialog[open], [popover], " +
          [...POPUP_ROLES].map(role => `[role=${role}]`).join(", ");
        const UNNAMED_ROLES = new Set(["generic", "none", "presentation"]);
        const CLOSING_ROLES = new Set(["button", "link"]);
        const NOTICE_ROLES = new Set(["alert", "status", "progressbar"]);
        const WORKING = "progress, [role=progressbar], [aria-busy=true]";
        const WORKING_TEXT = /^loading\b|(?:…|\.\.\.)$/i;
        const UNREAD = new Set([
          "noscript",
          "script",
          "select",
          "style",
          "svg",
          "template",
          "textarea",
        ]);
        const NAME_LIMIT = 900;
        const CONTROL_NAME_LIMIT = 80;
        const CONTROL_LIMIT = 60;
        const CLEAR_MARGIN_PX = 8;
        const STACKED_BARS = 4;
        const WAYS = [
          { direction: "up", horizontal: false, sign: -1 },
          { direction: "down", horizontal: false, sign: 1 },
          { direction: "left", horizontal: true, sign: -1 },
          { direction: "right", horizontal: true, sign: 1 },
        ];

        function viewportBox() {
          const quirks = document.compatMode === "BackCompat";
          const sized = quirks ? document.body : document.documentElement;
          return sized
            ? [sized.clientWidth, sized.clientHeight]
            : [window.innerWidth, window.innerHeight];
        }

        function parentOf(node) {
          if (node.assignedSlot) {
            return node.assignedSlot;
          }
          if (node.parentElement) {
            return node.parentElement;
          }
          const parent = node.parentNode;
          return parent && parent.host ? parent.host : null;
        }

        function deepestAt(x, y) {
          let found = document.elementFromPoint(x, y);
          while (found && found.shadowRoot) {
            const inner = found.shadowRoot.elementFromPoint(x, y);
            if (!inner || inner === found) {
              break;
            }
            found = inner;
          }
          return found;
        }

        function holds(outer, inner) {
          for (let node = inner; node; node = parentOf(node)) {
            if (node === outer) {
              return true;
            }
          }
          return false;
        }

        function visible(found) {
          if (found.getClientRects().length === 0) {
            return false;
          }
          const rect = found.getBoundingClientRect();
          return (
            rect.width > 0 &&
            rect.height > 0 &&
            getComputedStyle(found).visibility === "visible"
          );
        }

        function clickable(found) {
          return found.matches(betakeClickable.controls) || betakeClickable.handles(found);
        }

        function pressedInstead(label, control, node) {
          for (let up = node; up && up !== label; up = parentOf(up)) {
            if (up !== control && clickable(up)) {
              return up;
            }
          }
          return null;
        }

        function overflowOf(node, horizontal) {
          const style = getComputedStyle(node);
          return horizontal ? style.overflowX : style.overflowY;
        }

        function scrolling(horizontal) {
          const root = document.scrollingElement || document.documentElement;
          const room = node =>
            horizontal
              ? node.scrollWidth - node.clientWidth
              : node.scrollHeight - node.clientHeight;
          const position = node => (horizontal ? node.scrollLeft : node.scrollTop);
          const htmlOverflow = overflowOf(document.documentElement, horizontal);
          const bodyPropagates = htmlOverflow === "visible";
          const viewportOverflow =
            bodyPropagates && document.body
              ? overflowOf(document.body, horizontal)
              : htmlOverflow;
          const rootScrolls = room(root) >= 1 && !LOCKED.has(viewportOverflow);
          const scrolls = node => {
            if (node === root) {
              return rootScrolls;
            }
            if (node === document.documentElement) {
              return false;
            }
            if (node === document.body && bodyPropagates) {
              return false;
            }
            return SCROLLABLE.has(overflowOf(node, horizontal)) && room(node) >= 1;
          };
          return { root, room, position, rootScrolls, scrolls };
        }

        function holdsFixed(style) {
          return (
            style.transform !== "none" ||
            style.translate !== "none" ||
            style.rotate !== "none" ||
            style.scale !== "none" ||
            style.perspective !== "none" ||
            style.filter !== "none" ||
            style.backdropFilter !== "none" ||
            style.containerType !== "normal" ||
            FIXED_CONTAINMENT.test(style.contain) ||
            FIXED_WILL_CHANGE.test(style.willChange)
          );
        }

        function viewportFixed(node) {
          let fixed = null;
          for (
            let up = node;
            up && up !== document.documentElement;
            up = parentOf(up)
          ) {
            const style = getComputedStyle(up);
            if (fixed && holdsFixed(style)) {
              fixed = null;
            }
            if (!fixed && style.position === "fixed") {
              fixed = up;
            }
          }
          return fixed;
        }

        function onTop(element) {
          const { left, top, width, height } = element.getBoundingClientRect();
          const found = deepestAt(left + width / 2, top + height / 2);
          return found !== null && holds(element, found);
        }

        function contains({ left, top, right, bottom }, x, y) {
          return left <= x && x <= right && top <= y && y <= bottom;
        }

        function roleOf(element) {
          const role = betakeAria.getAriaRole(element);
          return role && !UNNAMED_ROLES.has(role) ? role : null;
        }

        function labelOf(element) {
          return betakeAria
            .normalizeWhiteSpace(betakeAria.getElementAccessibleNameText(element, false))
            .toWellFormed();
        }

        function textOf(element) {
          const words = [];
          let length = 0;
          const read = node => {
            if (length >= NAME_LIMIT) {
              return;
            }
            if (node.nodeType === Node.TEXT_NODE) {
              const text = betakeAria.normalizeWhiteSpace(node.data);
              if (text && getComputedStyle(parentOf(node)).visibility === "visible") {
                words.push(text);
                length += text.length + 1;
              }
              return;
            }
            if (
              node.nodeType !== Node.ELEMENT_NODE ||
              UNREAD.has(node.localName) ||
              getComputedStyle(node).display === "none"
            ) {
              return;
            }
            const inner =
              node.localName === "slot" && node.assignedNodes().length > 0
                ? node.assignedNodes()
                : (node.shadowRoot || node).childNodes;
            inner.forEach(read);
          };
          read(element);
          return words.join(" ");
        }

        function clipped(name) {
          return name.slice(0, NAME_LIMIT).toWellFormed() || null;
        }

        function nameOf(element) {
          return clipped(labelOf(element) || textOf(element));
        }

        function pops(element) {
          return (
            POPUP_ROLES.has(roleOf(element)) ||
            (element.hasAttribute("popover") && element.matches(":popover-open"))
          );
        }

        function paintsOver(element) {
          return ["::before", "::after"].some(part => {
            const { content, position } = getComputedStyle(element, part);
            return !UNPAINTED.has(content) && LIFTED.has(position);
          });
        }

        function layersOver(hit, target) {
          const layers = [];
          for (let node = hit; node && !holds(node, target); node = parentOf(node)) {
            layers.push(node);
          }
          return layers;
        }

        function speaks(element) {
          return Boolean(
            nameOf(element) ||
              betakePage.composedQuery(element, betakeClickable.controls).some(visible)
          );
        }

        function panelBeside(backdrop, target) {
          for (let layer = backdrop; layer && !holds(layer, target); layer = parentOf(layer)) {
            const siblings = layer.parentNode ? [...layer.parentNode.children] : [];
            const panel = siblings.find(
              sibling =>
                sibling !== layer &&
                !holds(sibling, target) &&
                visible(sibling) &&
                onTop(sibling) &&
                (pops(sibling) || LIFTED.has(getComputedStyle(sibling).position)) &&
                speaks(sibling)
            );
            if (panel) {
              return panel;
            }
          }
          return null;
        }

        function overlayAt(hit, target, [x, y]) {
          const layers = layersOver(hit, target);
          const popup = layers.findIndex(pops);
          const lifted = layers.findLastIndex(layer =>
            LIFTED.has(getComputedStyle(layer).position)
          );
          if (popup >= 0) {
            return { cover: layers[popup], overlay: layers[Math.max(popup, lifted)] };
          }
          if (lifted < 0) {
            const cover = layers.find(clickable) || layers.find(roleOf) || hit;
            return { cover, overlay: null };
          }
          const overlay = layers[lifted];
          const cover = layers
            .slice(0, lifted + 1)
            .findLast(layer => contains(layer.getBoundingClientRect(), x, y));
          if (cover && speaks(cover)) {
            return { cover, overlay };
          }
          const panel = panelBeside(overlay, target);
          return panel ? { cover: panel, overlay: panel } : { cover: cover || hit, overlay };
        }

        function hasDirectText(node) {
          for (const child of (node.shadowRoot || node).childNodes) {
            if (
              child.nodeType === Node.TEXT_NODE &&
              betakeAria.normalizeWhiteSpace(child.data)
            ) {
              return true;
            }
          }
          return false;
        }

        function speakerIn(cover) {
          for (let node = cover; node; ) {
            if (roleOf(node) || hasDirectText(node)) {
              return node;
            }
            const shown = [...(node.shadowRoot || node).children].filter(visible);
            if (shown.length !== 1 || CLOSING_ROLES.has(roleOf(shown[0]))) {
              break;
            }
            node = shown[0];
          }
          return betakePage.composedQuery(cover, POPUPS).find(visible) || cover;
        }

        function enabled(found) {
          for (let node = found; node; node = parentOf(node)) {
            if (node.getAttribute && node.getAttribute("aria-disabled") === "true") {
              return false;
            }
          }
          return !found.matches(":disabled");
        }

        function usable(element) {
          if (
            !visible(element) ||
            betakeAria.isElementHiddenForAria(element) ||
            !enabled(element)
          ) {
            return false;
          }
          for (let node = element; node; node = parentOf(node)) {
            if (node.hasAttribute && node.hasAttribute("inert")) {
              return false;
            }
          }
          return getComputedStyle(element).pointerEvents !== "none";
        }

        function controlOf(element) {
          const role = roleOf(element) || (element.localName === "summary" ? "button" : null);
          const name = labelOf(element);
          return role && name && name.length <= CONTROL_NAME_LIMIT
            ? { role, name, target: element }
            : null;
        }

        function controlsIn(overlay) {
          const controls = [];
          for (const element of betakePage.composedQuery(overlay, betakeClickable.controls)) {
            if (controls.length === CONTROL_LIMIT) {
              break;
            }
            if (CLOSING_ROLES.has(roleOf(element)) && usable(element)) {
              const control = controlOf(element);
              if (control) {
                controls.push(control);
              }
            }
          }
          return controls;
        }

        function referencedIds(element) {
          const ids = [];
          for (const attr of ["aria-controls", "aria-owns"]) {
            const value = element.getAttribute(attr);
            if (value) {
              ids.push(...value.trim().split(/\s+/).filter(Boolean));
            }
          }
          const popoverTarget = element.getAttribute("popovertarget");
          if (popoverTarget) {
            ids.push(popoverTarget);
          }
          return ids;
        }

        function controlsLayer(element, layer) {
          const ids = referencedIds(element);
          if (ids.length === 0) {
            return element.nextElementSibling === layer || element.previousElementSibling === layer;
          }
          const root = layer.getRootNode();
          return ids.some(id => {
            const target =
              typeof root.getElementById === "function" ? root.getElementById(id) : null;
            return target !== null && (target === layer || holds(layer, target));
          });
        }

        function openersOf(layer) {
          const openers = [];
          if (layer.id) {
            const id = CSS.escape(layer.id);
            openers.push(
              ...layer
                .getRootNode()
                .querySelectorAll(
                  `[aria-expanded=true][aria-controls~="${id}"], ` +
                    `[aria-expanded=true][aria-owns~="${id}"], [popovertarget="${id}"]`
                )
            );
          }
          const parent = layer.parentElement;
          if (parent && parent.localName === "details" && parent.open) {
            openers.push(...parent.querySelectorAll(":scope > summary"));
          }
          if (parent) {
            for (const sibling of parent.querySelectorAll(":scope > [aria-expanded=true]")) {
              if (controlsLayer(sibling, layer)) {
                openers.push(sibling);
              }
            }
          }
          return openers;
        }

        function openerOf(cover, overlay, target) {
          const layers = layersOver(cover, target);
          for (const element of layers.slice(0, layers.indexOf(overlay) + 1).flatMap(openersOf)) {
            if (
              element === target ||
              holds(cover, element) ||
              !usable(element) ||
              !onTop(element)
            ) {
              continue;
            }
            const control = controlOf(element);
            if (control) {
              return control;
            }
          }
          return null;
        }

        function stickyArea(node, root) {
          for (let up = parentOf(node); up; up = parentOf(up)) {
            if (up === root || up === document.documentElement || up === document.body) {
              return root;
            }
            const style = getComputedStyle(up);
            if (style.overflowX !== "visible" || style.overflowY !== "visible") {
              return up;
            }
          }
          return root;
        }

        function stays(node, scroller, root) {
          const fixed = viewportFixed(node);
          for (let up = node; up; up = parentOf(up)) {
            if (up === scroller) {
              return false;
            }
            if (
              up === fixed ||
              (getComputedStyle(up).position === "sticky" && stickyArea(up, root) === scroller)
            ) {
              return true;
            }
          }
          return true;
        }

        function shownArea(scroller, root) {
          const [width, height] = viewportBox();
          if (scroller === root) {
            return { left: 0, top: 0, right: width, bottom: height };
          }
          const rect = scroller.getBoundingClientRect();
          return {
            left: Math.max(rect.left, 0),
            top: Math.max(rect.top, 0),
            right: Math.min(rect.right, width),
            bottom: Math.min(rect.bottom, height),
          };
        }

        function scrollerOver(target, horizontal) {
          const { root, scrolls } = scrolling(horizontal);
          for (let node = target; node; node = parentOf(node)) {
            if (node === root || node === document.documentElement) {
              return null;
            }
            if (scrolls(node)) {
              return node;
            }
          }
          return null;
        }

        function scrollersOf({ target, hit, framed }, horizontal) {
          const { root, rootScrolls } = scrolling(horizontal);
          const own = scrollerOver(target, horizontal);
          const top = window.top === window;
          const scrollers = [];
          if (own && own !== target && !framed && holds(own, hit)) {
            scrollers.push({ scroller: own, nested: true });
          }
          if (rootScrolls && (top || (!own && !framed))) {
            scrollers.push({ scroller: root, nested: !top });
          }
          return scrollers;
        }

        function clearance(box, cover, { horizontal, sign }) {
          const [near, far, start, end] = horizontal
            ? [box.left, box.right, cover.left, cover.right]
            : [box.top, box.bottom, cover.top, cover.bottom];
          return Math.ceil((sign < 0 ? end - near : far - start) + CLEAR_MARGIN_PX);
        }

        function shifted(box, pixels, { horizontal, sign }) {
          const along = -sign * pixels;
          const [dx, dy] = horizontal ? [along, 0] : [0, along];
          return {
            left: box.left + dx,
            top: box.top + dy,
            right: box.right + dx,
            bottom: box.bottom + dy,
          };
        }

        function clearing(over, way, { scroller, nested }) {
          const { target, box, cover } = over;
          const { root, room, position } = scrolling(way.horizontal);
          if (stays(target, scroller, root) || !stays(cover, scroller, root)) {
            return null;
          }
          const travel =
            way.sign < 0 ? position(scroller) : room(scroller) - position(scroller);
          const area = shownArea(scroller, root);
          let blocker = cover;
          for (let bars = 0; bars < STACKED_BARS; bars++) {
            const pixels = clearance(box, blocker.getBoundingClientRect(), way);
            const moved = shifted(box, pixels, way);
            if (
              pixels > travel ||
              !contains(area, moved.left, moved.top) ||
              !contains(area, moved.right, moved.bottom)
            ) {
              return null;
            }
            const center = [(moved.left + moved.right) / 2, (moved.top + moved.bottom) / 2];
            const hit = deepestAt(...center);
            const next =
              hit && !holds(hit, target) && !holds(target, hit) && stays(hit, scroller, root)
                ? overlayAt(hit, target, center).cover
                : null;
            if (!next) {
              return { direction: way.direction, pixels, nested };
            }
            blocker = next;
          }
          return null;
        }

        function scrollClear(over) {
          return WAYS.flatMap(way =>
            scrollersOf(over, way.horizontal).map(scroller => clearing(over, way, scroller))
          )
            .filter(Boolean)
            .reduce((best, way) => (best && best.pixels <= way.pixels ? best : way), null);
        }

        function describe({ target, box, hit, point, framed }) {
          betakeAria.beginAriaCaches();
          try {
            if (holds(hit, target)) {
              return {
                by: "cover",
                cover: {
                  role: roleOf(hit) || hit.localName,
                  name: clipped(labelOf(hit)),
                  target: hit,
                  controls: [],
                  opener: null,
                  escapable: false,
                  passing: paintsOver(hit),
                  scroll: null,
                },
              };
            }
            const { cover, overlay } = overlayAt(hit, target, point);
            const speaker = speakerIn(cover);
            const role = roleOf(speaker);
            const name = nameOf(speaker) || nameOf(cover);
            const opener = overlay && openerOf(cover, overlay, target);
            const quiet = !betakePage
              .composedQuery(cover, betakeClickable.controls)
              .some(visible);
            return {
              by: "cover",
              cover: {
                role: role || speaker.localName,
                name,
                target: speaker,
                controls: overlay ? controlsIn(overlay) : [],
                opener,
                escapable: pops(speaker) || opener !== null,
                passing:
                  overlay !== null &&
                  quiet &&
                  (name === null ||
                    NOTICE_ROLES.has(role) ||
                    WORKING_TEXT.test(name) ||
                    cover.matches(WORKING) ||
                    betakePage.composedQuery(cover, WORKING).some(visible)),
                scroll: overlay && scrollClear({ target, box, hit, cover, framed }),
              },
            };
          } finally {
            betakeAria.endAriaCaches();
          }
        }

        function cutOff(found, x, y) {
          let { position } = getComputedStyle(found);
          for (
            let up = parentOf(found);
            up && up !== document.body && up !== document.documentElement;
            up = parentOf(up)
          ) {
            const style = getComputedStyle(up);
            if (position === "fixed") {
              return false;
            }
            if (position === "absolute" && style.position === "static") {
              continue;
            }
            if (
              (style.overflowX !== "visible" || style.overflowY !== "visible") &&
              !contains(up.getBoundingClientRect(), x, y)
            ) {
              return true;
            }
            position = style.position;
          }
          return false;
        }

        function covering(found, [x, y]) {
          const hit = deepestAt(x, y);
          if (hit === null) {
            return { by: "outside" };
          }
          const control = found.localName === "label" ? found.control : found;
          if (control && holds(control, hit)) {
            return null;
          }
          const labels = [...(found.localName === "label" ? [found] : found.labels || [])];
          const label = labels.find(candidate => holds(candidate, hit));
          const instead = label && control ? pressedInstead(label, control, hit) : null;
          if (instead === null && (label || holds(found, hit))) {
            return null;
          }
          const parts = [found, ...labels];
          if (parts.every(part => getComputedStyle(part).pointerEvents === "none")) {
            return { by: "through" };
          }
          const shows = parts.some(
            part =>
              [...part.getClientRects()].some(rect => contains(rect, x, y)) &&
              !cutOff(part, x, y)
          );
          const around = instead === null && holds(hit, found) && !paintsOver(hit);
          if (!shows || around) {
            return { by: "beside" };
          }
          return describe({
            target: found,
            box: found.getBoundingClientRect(),
            hit: instead || hit,
            point: [x, y],
            framed: false,
          });
        }

        function frameCovering({ point, frame, box, child }) {
          const hit = deepestAt(...point);
          if (hit === null) {
            return { by: "outside" };
          }
          const [left, top, width, height] = frame;
          if (FRAME_NAMES.includes(hit.localName)) {
            const shown = hit.getBoundingClientRect();
            if (
              shown.left <= left + 1 &&
              shown.top <= top + 1 &&
              shown.right >= left + width - 1 &&
              shown.bottom >= top + height - 1
            ) {
              return null;
            }
          }
          const holder = betakePage
            .frameElements()
            .find(element => betakePage.frameIdOf(element) === child);
          const target = holder || document.body || document.documentElement;
          if (holds(hit, target) && !paintsOver(hit)) {
            return { by: "beside" };
          }
          const [x, y, boxWidth, boxHeight] = box;
          return describe({
            target,
            box: { left: x, top: y, right: x + boxWidth, bottom: y + boxHeight },
            hit,
            point,
            framed: true,
          });
        }

        return {
          FRAME_NAMES,
          SCROLLABLE,
          clickable,
          covering,
          deepestAt,
          enabled,
          frameCovering,
          holds,
          parentOf,
          pressedInstead,
          scrolling,
          viewportBox,
          viewportFixed,
          visible,
        };
      })();
