
({ dialog, targets }) => {
  const body = document.body;
  const root = document.documentElement;
  const parentOf = (node) => node.assignedSlot || node.parentElement
    || (node.parentNode && node.parentNode.host) || null;
  const within = (outer, node) => {
    for (let current = node; current !== null; current = parentOf(current)) {
      if (current === outer) return true;
    }
    return false;
  };
  const layer = (element) => {
    let current = element;
    while (parentOf(current) !== null && parentOf(current) !== body
      && parentOf(current) !== root) current = parentOf(current);
    return current;
  };
  const isModal = (element) => {
    try {
      return element.matches(':modal');
    } catch (error) {
      return false;
    }
  };
  const nativeModal = Array.from(document.querySelectorAll('dialog[open]'))
    .find(isModal) || null;
  const pointerless = body !== null && (getComputedStyle(body).pointerEvents === 'none'
    || getComputedStyle(root).pointerEvents === 'none');
  const behind = (target) => {
    if (!(target instanceof Element) || !target.isConnected) return false;
    if (within(dialog, target)) return false;
    if (target.closest('[inert]') !== null) return true;
    if (nativeModal !== null && !within(nativeModal, target)) return true;
    if (pointerless && getComputedStyle(target).pointerEvents === 'none') return true;
    const rect = target.getBoundingClientRect();
    const x = (rect.left + rect.right) / 2;
    const y = (rect.top + rect.bottom) / 2;
    if (rect.width === 0 || rect.height === 0 || x < 0 || y < 0
      || x >= window.innerWidth || y >= window.innerHeight) return false;
    const hit = document.elementFromPoint(x, y);
    if (hit === null || within(target, hit) || within(hit, target)) return false;
    return within(dialog, hit) || !within(layer(hit), target);
  };
  if (!(dialog instanceof Element) || !dialog.isConnected) {
    return targets.map(() => false);
  }
  return targets.map(behind);
}
