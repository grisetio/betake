"use strict";

var betakePage =
  typeof betakePage === "object"
    ? betakePage
    : (() => {
        const aria = betakeAria;
        const DOCUMENT = Array.from(crypto.getRandomValues(new Uint32Array(4)), word =>
          word.toString(16).padStart(8, "0")
        ).join("");
        const NAME_LIMIT = 900;
        const CHOICE_ROLES = new Set(["checkbox", "radio"]);
        const elements = new Map();
        const handles = new WeakMap();
        let issued = 0;

        class StaleHandle extends Error {}

        const handleOf = element => {
          let id = handles.get(element);
          if (id === undefined) {
            issued += 1;
            id = String(issued);
            handles.set(element, id);
          }
          elements.set(id, new WeakRef(element));
          return id;
        };

        const markerOf = element => ({ $element: handleOf(element), $document: DOCUMENT });

        const isMarker = value =>
          typeof value.$element === "string" &&
          typeof value.$document === "string" &&
          Object.keys(value).length === 2;

        const elementOf = marker => {
          const element =
            marker.$document === DOCUMENT ? elements.get(marker.$element)?.deref() : undefined;
          if (element === undefined) {
            throw new StaleHandle();
          }
          return element;
        };

        const fromWire = value => {
          if (Array.isArray(value)) {
            return value.map(fromWire);
          }
          if (value === null || typeof value !== "object") {
            return value;
          }
          if (isMarker(value)) {
            return elementOf(value);
          }
          return Object.fromEntries(
            Object.entries(value).map(([key, item]) => [key, fromWire(item)])
          );
        };

        const toWire = (value, seen = new Set()) => {
          if (value === undefined || value === null) {
            return null;
          }
          const type = typeof value;
          if (type === "number") {
            return Number.isFinite(value) ? value : null;
          }
          if (type === "string" || type === "boolean") {
            return value;
          }
          if (type !== "object") {
            return null;
          }
          if (value instanceof Element) {
            return markerOf(value);
          }
          if (value instanceof Node || seen.has(value)) {
            return null;
          }
          seen.add(value);
          const wired = Array.isArray(value)
            ? value.map(item => toWire(item, seen))
            : Object.fromEntries(
                Object.keys(value).map(key => [key, toWire(value[key], seen)])
              );
          seen.delete(value);
          return wired;
        };

        const described = error => String((error && error.message) || error);

        const run = (script, receiver, arg) => {
          let args;
          try {
            args =
              receiver === null
                ? [fromWire(arg)]
                : [elementOf(receiver), fromWire(arg)];
          } catch (error) {
            if (error instanceof StaleHandle) {
              return { stale: true };
            }
            throw error;
          }
          let result;
          try {
            result = script(...args);
          } catch (error) {
            return { thrown: described(error) };
          }
          if (result !== null && typeof result === "object" && typeof result.then === "function") {
            return Promise.resolve(result).then(
              value => ({ value: toWire(value) }),
              error => ({ thrown: described(error) })
            );
          }
          return { value: toWire(result) };
        };

        const live = pairs =>
          pairs.map(
            ([document, id]) => document === DOCUMENT && elements.get(id)?.deref() !== undefined
          );

        const forgetCollected = () => {
          for (const [id, held] of elements) {
            if (held.deref() === undefined) {
              elements.delete(id);
            }
          }
        };

        const composedQuery = (root, selector) => {
          const found = [];
          const visit = scope => {
            for (const element of scope.querySelectorAll("*")) {
              if (element.matches(selector)) {
                found.push(element);
              }
              if (element.shadowRoot) {
                visit(element.shadowRoot);
              }
            }
          };
          if (root.shadowRoot) {
            visit(root.shadowRoot);
          }
          visit(root);
          return found;
        };

        const frameIdOf = element => {
          try {
            const id = browser.runtime.getFrameId(element);
            return id > 0 ? id : null;
          } catch (error) {
            return null;
          }
        };

        const frameElements = (root = document) => composedQuery(root, "iframe, frame");

        const contentOrigin = element => {
          const box = element.getBoundingClientRect();
          const style = getComputedStyle(element);
          return [
            box.left + element.clientLeft + parseFloat(style.paddingLeft || "0"),
            box.top + element.clientTop + parseFloat(style.paddingTop || "0"),
          ];
        };

        const frameOrigin = frameId => {
          const holder = frameElements().find(element => frameIdOf(element) === frameId);
          return holder === undefined ? null : contentOrigin(holder);
        };

        const statesOf = node => {
          const states = [];
          if (node.checked === "mixed") {
            states.push("checked=mixed");
          }
          if (node.checked === true) {
            states.push("checked");
          }
          if (node.disabled) {
            states.push("disabled");
          }
          if (node.expanded) {
            states.push("expanded");
          }
          if (node.invalid === "grammar" || node.invalid === "spelling") {
            states.push(`invalid=${node.invalid}`);
          }
          if (node.invalid === true) {
            states.push("invalid");
          }
          if (node.level) {
            states.push(`level=${node.level}`);
          }
          if (node.pressed === "mixed") {
            states.push("pressed=mixed");
          }
          if (node.pressed === true) {
            states.push("pressed");
          }
          if (node.selected === true) {
            states.push("selected");
          }
          return states;
        };

        const shownName = name => (name && name.length <= NAME_LIMIT ? name : null);

        const entryOf = (node, valueRoles) => {
          if (typeof node === "string") {
            return { role: "text", name: null, states: [], value: node, ref: null, children: [] };
          }
          const element = aria.ariaNodeElement(node);
          const entry = {
            role: node.role,
            name: shownName(node.name),
            states: statesOf(node),
            value: null,
            element,
            ref: node.ref ? handleOf(element) : null,
            children: [],
          };
          if (node.role === "iframe") {
            if (entry.ref !== null) {
              entry.frame = frameIdOf(element);
            }
            return entry;
          }
          const single =
            node.children.length === 1 &&
            typeof node.children[0] === "string" &&
            Object.keys(node.props).length === 0
              ? node.children[0]
              : undefined;
          if (single === undefined) {
            entry.children = node.children.map(child => entryOf(child, valueRoles));
          } else if (!valueRoles.has(node.role)) {
            entry.value = single;
          }
          return entry;
        };

        const unwrapAnonymous = entries =>
          entries.length === 1 && entries[0].role === "generic" && entries[0].name === null
            ? entries[0].children
            : entries;

        const queryRole = (scope, matches) => {
          const found = [];
          const visit = root => {
            const shadows = [];
            if (root.shadowRoot) {
              shadows.push(root.shadowRoot);
            }
            for (const element of root.querySelectorAll("*")) {
              if (matches(element)) {
                found.push(element);
              }
              if (element.shadowRoot) {
                shadows.push(element.shadowRoot);
              }
            }
            shadows.forEach(visit);
          };
          aria.beginAriaCaches();
          try {
            visit(scope);
          } finally {
            aria.endAriaCaches();
          }
          return found;
        };

        const roleMatcher = (role, name) => element => {
          if (aria.getAriaRole(element) !== role || aria.isElementHiddenForAria(element)) {
            return false;
          }
          if (name === null) {
            return true;
          }
          const accessible = aria.normalizeWhiteSpace(
            aria.getElementAccessibleNameText(element, false)
          );
          return accessible === aria.normalizeWhiteSpace(name);
        };

        const countNamed = (entries, role, name) => {
          let count = 0;
          const pending = [...entries];
          while (pending.length) {
            const entry = pending.pop();
            if (entry.role === "iframe") {
              continue;
            }
            if (entry.role === role && entry.name === name) {
              count += 1;
            }
            pending.push(...entry.children);
          }
          return count;
        };

        const walk = (entries, visit, anchor = null) => {
          for (const entry of entries) {
            visit(entry, anchor);
            walk(entry.children, visit, entry.ref !== null ? entry : anchor);
          }
        };

        const locateChoices = roots => {
          const known = new Set();
          walk(roots, entry => {
            if (entry.ref !== null && CHOICE_ROLES.has(entry.role)) {
              known.add(entry.element);
            }
          });
          const owning = document.querySelector("[aria-owns]") !== null;
          walk(roots, (entry, anchor) => {
            if (
              entry.ref !== null ||
              entry.name === null ||
              !CHOICE_ROLES.has(entry.role) ||
              countNamed(anchor === null ? roots : anchor.children, entry.role, entry.name) !== 1
            ) {
              return;
            }
            const found = queryRole(
              anchor === null ? document : anchor.element,
              roleMatcher(entry.role, entry.name)
            );
            if (found.length === 1 && found[0].isConnected && !known.has(found[0]) && !owning) {
              entry.choice = handleOf(found[0]);
              entry.target = found[0];
            }
          });
        };

        const hasReferencedDescendant = entry => {
          const pending = [...entry.children];
          while (pending.length) {
            const child = pending.pop();
            if (child.ref !== null) {
              return true;
            }
            pending.push(...child.children);
          }
          return false;
        };

        const contentName = (element, role) => {
          if (!element.isConnected || element.getRootNode() !== element.ownerDocument) {
            return null;
          }
          const roots = aria.generateAriaTree(element, { mode: "default", depth: 1 }).root
            .children;
          if (roots.length !== 1 || typeof roots[0] === "string" || roots[0].role !== role) {
            return null;
          }
          return shownName(roots[0].name);
        };

        const lookupMatcher = ({ kind, query }) => {
          const texts = new Map();
          if (kind === "role") {
            return roleMatcher(query, null);
          }
          if (kind === "label") {
            const wanted = aria.normalizeWhiteSpace(query).toLowerCase();
            return element =>
              aria
                .getElementLabels(texts, element)
                .some(label => label.normalized.toLowerCase().includes(wanted));
          }
          return element =>
            aria.elementMatchesText(texts, element, text => text.full.includes(query)) ===
            "self";
        };

        const flatten = (roots, interactive, matches) => {
          const flat = [];
          const visit = (entry, depth) => {
            const item = { depth, role: entry.role };
            for (const key of ["name", "value", "ref", "frame", "choice"]) {
              if (entry[key] !== null && entry[key] !== undefined) {
                item[key] = entry[key];
              }
            }
            if (entry.states.length) {
              item.states = entry.states;
            }
            if (
              entry.name === null &&
              entry.ref !== null &&
              interactive.has(entry.role) &&
              hasReferencedDescendant(entry)
            ) {
              item.contentName = contentName(entry.element, entry.role);
            }
            const target = entry.ref !== null ? entry.element : entry.target;
            if (matches !== null && target !== undefined && target !== null) {
              item.hit = matches(target);
            }
            flat.push(item);
            for (const child of entry.children) {
              visit(child, depth + 1);
            }
          };
          for (const entry of roots) {
            visit(entry, 0);
          }
          return flat;
        };

        const observe = ({ interactive, valueRoles, lookup }) => {
          forgetCollected();
          const root = document.querySelector("body, frameset");
          if (root === null) {
            return { ready: false };
          }
          const snapshot = aria.generateAriaTree(root, { mode: "ai" });
          const valued = new Set(valueRoles);
          const roots = unwrapAnonymous(
            snapshot.root.children.map(child => entryOf(child, valued))
          );
          locateChoices(roots);
          let matches = null;
          if (lookup) {
            aria.beginAriaCaches();
            matches = lookupMatcher(lookup);
          }
          try {
            return {
              ready: true,
              document: DOCUMENT,
              url: document.URL,
              entries: flatten(roots, new Set(interactive), matches),
            };
          } finally {
            if (lookup) {
              aria.endAriaCaches();
            }
          }
        };

        let changes = null;

        const watchChanges = () => {
          const watch = { at: performance.now(), lease: null };
          const changed = () => {
            watch.at = performance.now();
          };
          const observer = new MutationObserver(changed);
          observer.observe(document, {
            subtree: true,
            childList: true,
            attributes: true,
            characterData: true,
          });
          document.addEventListener("DOMContentLoaded", changed, { once: true });
          watch.stop = () => {
            observer.disconnect();
            changes = null;
          };
          return watch;
        };

        const quiet = watchMs => {
          changes ??= watchChanges();
          clearTimeout(changes.lease);
          changes.lease = setTimeout(changes.stop, watchMs);
          return {
            quietMs:
              document.readyState === "loading" ? 0 : Math.floor(performance.now() - changes.at),
            frames: frameElements()
              .filter(holder => holder.checkVisibility({ visibilityProperty: true }))
              .map(frameIdOf),
          };
        };

        return {
          run,
          live,
          observe,
          quiet,
          frameIdOf,
          frameElements,
          frameOrigin,
          contentOrigin,
          composedQuery,
        };
      })();
