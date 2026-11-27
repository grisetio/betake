
({ elements, limit }) => {

  const parentOf = (node) => node.assignedSlot || node.parentElement
    || (node.parentNode && node.parentNode.host) || null;
  const composedContains = (outer, node) => {
    for (let current = node; current !== null; current = parentOf(current)) {
      if (current === outer) return true;
    }
    return false;
  };

  const controls = 'a[href], button, input, select, textarea, summary, '
    + '[role=button], [role=link], [role=checkbox], [role=radio], [role=tab], '
    + '[role=menuitem], [role=option], [role=switch], [role=combobox], '
    + '[role=textbox]';
  const holding = new Map();
  for (const element of elements) {
    for (let node = parentOf(element); node !== null; node = parentOf(node)) {
      holding.set(node, (holding.get(node) || 0) + 1);
    }
  }
  const flat = (text) => text.replace(/\s+/g, ' ').trim();
  const shown = (element) => element.checkVisibility({
    visibilityProperty: true, opacityProperty: true });
  return elements.map((element) => {
    let row = null;
    for (let node = parentOf(element); node !== null && holding.get(node) === 1;
      node = parentOf(node)) row = node;
    if (row === null) return null;
    const plain = [];
    const labels = [];
    const walker = row.ownerDocument.createTreeWalker(row, NodeFilter.SHOW_TEXT);
    for (let text = walker.nextNode(); text !== null; text = walker.nextNode()) {
      const holder = text.parentElement;
      if (holder === null || composedContains(element, text) || !shown(holder)) continue;
      const words = flat(text.data);
      if (!words) continue;
      const control = holder.closest(controls);
      (control !== null && composedContains(row, control) ? labels : plain).push(words);
      if (plain.join(' ').length > limit) break;
    }
    return flat((plain.length > 0 ? plain : labels).join(' ')).slice(0, limit) || null;
  });
}
