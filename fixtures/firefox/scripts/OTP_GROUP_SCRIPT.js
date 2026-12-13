(target, length) => {
  if (!target.isConnected) throw new Error('detached');
  if (target.localName !== 'input' || length < 4 || length > 8) return [];
  const root = target.getRootNode();
  const eligible = (input) => {
    if (input.form !== target.form || input.readOnly || input.matches(':disabled')
        || !['text', 'tel', 'number', 'password'].includes(input.type)) return false;
    const rect = input.getBoundingClientRect();
    if (!input.getClientRects().length || rect.width <= 0 || rect.height <= 0
        || getComputedStyle(input).visibility !== 'visible') return false;
    for (let node = input; node; node = node.parentElement) {
      if (node.getAttribute('aria-disabled') === 'true'
          || Number(getComputedStyle(node).opacity) === 0) return false;
    }
    return true;
  };
  const row = (inputs) => {
    const rects = inputs.map((input) => input.getBoundingClientRect());
    const first = rects[0];
    if (!rects.every((rect, i) => rect.width > 0 && rect.width <= 96 && rect.height > 0
        && Math.abs(rect.top - first.top) <= Math.max(first.height, 24)
        && (i === 0 || rect.left >= rects[i - 1].right - 1))) return false;
    const widths = rects.map((rect) => rect.width);
    if (Math.max(...widths) > 1.5 * Math.min(...widths)) return false;
    if (inputs.every((input) => input.maxLength === 1)) return true;
    if (inputs.some((input) => input.maxLength >= 2 && input.maxLength <= 5)) return false;
    return inputs.some((input, i) => input.inputMode === 'numeric'
      || input.autocomplete === 'one-time-code' || input.size <= 2
      || rects[i].width <= 2.2 * rects[i].height);
  };
  let ancestor = target.parentNode;
  for (let depth = 1; depth <= 4 && ancestor; depth++, ancestor = ancestor.parentNode) {
    const inputs = [];
    for (const input of ancestor.querySelectorAll('input')) {
      if (!eligible(input)) continue;
      inputs.push(input);
      if (inputs.length > length || inputs[0] !== target) return [];
    }
    if (inputs.length === length) {
      const peers = inputs.every((input) => {
        let node = input;
        for (let i = 0; i < depth; i++) node = node?.parentNode;
        return node === ancestor;
      });
      return peers && row(inputs) ? inputs : [];
    }
    if (ancestor === root || ancestor.matches('form, fieldset, [role="group"], [role="dialog"], body')) break;
  }
  return [];
}
