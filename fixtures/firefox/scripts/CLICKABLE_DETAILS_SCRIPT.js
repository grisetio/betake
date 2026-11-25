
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
