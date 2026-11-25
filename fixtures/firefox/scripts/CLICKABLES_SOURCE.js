(arg) => { const found = (
({ marks, limit, budget, root }) => {

  const parentOf = (node) => node.assignedSlot || node.parentElement
    || (node.parentNode && node.parentNode.host) || null;
  const composedContains = (outer, node) => {
    for (let current = node; current !== null; current = parentOf(current)) {
      if (current === outer) return true;
    }
    return false;
  };
"use strict";

var betakeClickable =
  typeof betakeClickable === "object"
    ? betakeClickable
    : {
        controls:
          "a[href], button, input, select, textarea, summary, " +
          "[role=button], [role=link], [role=checkbox], [role=radio], [role=tab], " +
          "[role=menuitem], [role=option], [role=switch]",
        handles: element =>
          element.hasAttribute("onclick") ||
          (element.hasAttribute("tabindex") && element.tabIndex >= 0),
      };

  const pointerCursors = new Set(['pointer', 'grab', 'move']);
  const native = betakeClickable.controls;
  const pointer = (element) =>
    element !== null && pointerCursors.has(getComputedStyle(element).cursor);
  const blocking = new Set(marks.filter((mark) => !mark.disabled
    && mark.getAttribute('aria-disabled') !== 'true'));
  const holdsBlocking = new Set();
  for (const mark of blocking) {
    for (let current = mark; current !== null && !holdsBlocking.has(current);
      current = parentOf(current)) holdsBlocking.add(current);
  }
  const unrendered = (control) => {
    const box = control.getBoundingClientRect();
    const look = getComputedStyle(control);
    return box.width < 4 || box.height < 4 || look.visibility === 'hidden'
      || Number(look.opacity) === 0;
  };
  const labelsHiddenChoice = (element) => element.localName === 'label'
    && element.control !== null && element.control.matches(
      'input[type=radio], input[type=checkbox]')
    && !element.control.disabled && unrendered(element.control);
  const width = window.innerWidth;
  const height = window.innerHeight;
  const found = [];
  const foundSet = new Set();
  const insideClaimed = (element) => {
    for (let current = element; current !== null; current = parentOf(current)) {
      if (blocking.has(current) || foundSet.has(current)) return true;
    }
    return false;
  };
  const pending = [root || document.body || document.documentElement];
  let visited = 0;
  while (pending.length > 0 && found.length < limit && visited < budget) {
    const element = pending.pop();
    visited += 1;
    const light = element.children;
    for (let index = light.length - 1; index >= 0; index -= 1) pending.push(light[index]);
    if (element.shadowRoot !== null) {
      const shadow = element.shadowRoot.children;
      for (let index = shadow.length - 1; index >= 0; index -= 1) {
        pending.push(shadow[index]);
      }
    }
    if (element === root || element === document.body
      || element === document.documentElement) continue;
    const style = getComputedStyle(element);
    const clickable = (pointer(element) && !pointer(parentOf(element)))
      || betakeClickable.handles(element)
      || labelsHiddenChoice(element);
    if (!clickable) continue;
    if (element.matches(native) && !element.disabled) continue;
    if (style.visibility === 'hidden' || Number(style.opacity) === 0) continue;
    const rect = element.getBoundingClientRect();
    const left = Math.max(rect.left, 0);
    const top = Math.max(rect.top, 0);
    const right = Math.min(rect.right, width);
    const bottom = Math.min(rect.bottom, height);
    if (right - left < 8 || bottom - top < 8) continue;
    if (holdsBlocking.has(element) || insideClaimed(element)) continue;
    const scope = element.getRootNode();
    const probe = typeof scope.elementFromPoint === 'function' ? scope : document;
    const hit = probe.elementFromPoint((left + right) / 2, (top + bottom) / 2);
    if (hit === null || !(composedContains(element, hit)
      || composedContains(hit, element))) continue;
    found.push(element);
    foundSet.add(element);
  }
  return found;
}
)(arg); return { found: Array.from(found), described: (
(elements, marks) => {

  const parentOf = (node) => node.assignedSlot || node.parentElement
    || (node.parentNode && node.parentNode.host) || null;
  const composedContains = (outer, node) => {
    for (let current = node; current !== null; current = parentOf(current)) {
      if (current === outer) return true;
    }
    return false;
  };

  return {
    details: elements.map((element) => {
      const rect = element.getBoundingClientRect();
      const image = element.querySelector('img[alt]');
      const label = element.getAttribute('aria-label') || element.getAttribute('title')
        || (image && image.getAttribute('alt')) || element.innerText || '';
      const name = label.replace(/\s+/g, ' ').trim().slice(0, 80);
      return [rect.left, rect.top, rect.width, rect.height, name];
    }),
    absorbed: marks.flatMap((mark, index) =>
      elements.some((element) => composedContains(element, mark)) ? [index] : []),
  };
}
)(found, arg.marks) }; }