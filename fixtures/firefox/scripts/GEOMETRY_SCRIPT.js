
({ elements, framed, shown }) => {
  const scroll = [window.scrollX, window.scrollY];
  const root = document.scrollingElement;
  const parentOf = (node) => {
    if (node.assignedSlot) return node.assignedSlot;
    if (node.parentElement) return node.parentElement;
    const parent = node.parentNode;
    return parent instanceof ShadowRoot ? parent.host : null;
  };
  const transparency = new Map();
  const transparent = (node) => {
    if (node === null) return false;
    if (!transparency.has(node)) {
      transparency.set(node, Number(getComputedStyle(node).opacity) === 0
        || transparent(parentOf(node)));
    }
    return transparency.get(node);
  };
  const placements = elements.map((element) => {
    if (!element.isConnected || element.getClientRects().length === 0) return null;
    const rect = element.getBoundingClientRect();
    const within = framed ? [scroll[0], scroll[1]] : [0, 0];
    for (let node = parentOf(element); node; node = parentOf(node)) {
      if (node === root) continue;
      within[0] += node.scrollLeft;
      within[1] += node.scrollTop;
    }
    const page = framed ? [0, 0] : scroll;
    const placement = [
      rect.left + page[0] + within[0], rect.top + page[1] + within[1],
      rect.width, rect.height, rect.left, rect.top, within[0], within[1],
    ];
    if (shown) {
      placement.push(rect.width >= 1 && rect.height >= 1
        && getComputedStyle(element).visibility === 'visible'
        && !transparent(element) ? 1 : 0);
    }
    return placement;
  });
  return [scroll, placements, [window.innerWidth, window.innerHeight]];
}
