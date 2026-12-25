"use strict";

var betakeFocus =
  typeof betakeFocus === "object"
    ? betakeFocus
    : (() => {
        const THEFT_FRAMES = 2;
        const THEFT_WAIT_MS = 100;

        const frame = () =>
          new Promise(resolve => window.requestAnimationFrame(() => resolve()));

        const painted = async () => {
          for (let waited = 0; waited < THEFT_FRAMES; waited++) {
            await frame();
          }
        };

        const settled = () =>
          Promise.race([
            painted(),
            new Promise(resolve => window.setTimeout(resolve, THEFT_WAIT_MS)),
          ]);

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

        function holds(outer, inner) {
          for (let node = inner; node; node = parentOf(node)) {
            if (node === outer) {
              return true;
            }
          }
          return false;
        }

        function deepActive() {
          let active = document.activeElement;
          while (active && active.shadowRoot && active.shadowRoot.activeElement) {
            active = active.shadowRoot.activeElement;
          }
          return active;
        }

        function rendered(found) {
          return (
            found.getClientRects().length > 0 &&
            getComputedStyle(found).visibility === "visible"
          );
        }

        function labelledControl(found) {
          return found.localName === "label" && found.control ? found.control : found;
        }

        function focused(found, exact = false) {
          return (
            document.hasFocus() &&
            (exact ? deepActive() === found : holds(found, deepActive()))
          );
        }

        function inert(found) {
          for (let node = found; node; node = parentOf(node)) {
            if (node.inert) {
              return true;
            }
          }
          return false;
        }

        function blocker(found, landed) {
          if (found.matches(":disabled")) {
            return { blocked: "disabled" };
          }
          if (!rendered(found)) {
            return { blocked: "hidden" };
          }
          const dialogs = Array.from(document.querySelectorAll("dialog:modal"));
          if (dialogs.some(dialog => !holds(dialog, found))) {
            return { blocked: "dialog" };
          }
          if (inert(found)) {
            return { blocked: "inert" };
          }
          if (landed) {
            const active = deepActive();
            return { blocked: "taken", by: active ? active.localName : "page" };
          }
          return { blocked: "unfocusable" };
        }

        async function place(control, exact = false) {
          if (focused(control, exact)) {
            return { holder: control, exact };
          }
          let landed = false;
          const land = () => {
            landed = true;
          };
          control.addEventListener("focus", land, { capture: true });
          try {
            control.focus({ focusVisible: true });
            await settled();
          } finally {
            control.removeEventListener("focus", land, { capture: true });
          }
          return focused(control, exact)
            ? { holder: control, exact }
            : blocker(control, landed);
        }

        async function take(found, around) {
          const control = labelledControl(found);
          const placed = await place(control, false);
          if (!around || placed.blocked !== "unfocusable") {
            return placed;
          }
          for (let node = parentOf(control); node; node = parentOf(node)) {
            if (node.tabIndex >= 0) {
              return place(node, true);
            }
          }
          return placed;
        }

        return { parentOf, holds, deepActive, rendered, labelledControl, focused, take };
      })();
