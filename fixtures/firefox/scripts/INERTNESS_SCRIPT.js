
({ dialogs, explicit, limit }) => {
  const body = document.body;
  const root = document.documentElement;
  if (body === null) return { dialogs: dialogs.map(() => null), inert: 0 };
  const candidates = explicit ? dialogs : Array.from(
    document.querySelectorAll('[role=dialog], [role=alertdialog], dialog[open]'));
  const isModal = (element) => {
    try {
      return element.matches(':modal');
    } catch (error) {
      return false;
    }
  };
  const nativeModal = Array.from(document.querySelectorAll('dialog[open]'))
    .find(isModal) || null;
  const pointerless = getComputedStyle(body).pointerEvents === 'none'
    || getComputedStyle(root).pointerEvents === 'none';
  const hidesSiblings = Array.from(body.children)
    .some((child) => child.getAttribute('aria-hidden') === 'true');
  const marked = nativeModal !== null || pointerless || hidesSiblings
    || document.querySelector('[inert]') !== null;
  if (!marked && candidates.length === 0) return { dialogs: [], inert: 0 };
  const shown = (element) => {
    if (!element.isConnected || element.getClientRects().length === 0) return false;
    return getComputedStyle(element).visibility !== 'hidden';
  };
  const topLevel = (element) => {
    let current = element;
    while (current.parentElement !== null && current.parentElement !== body
      && current.parentElement !== root) current = current.parentElement;
    return current;
  };
  const inert = (element) => element.closest('[inert]') !== null
    || (nativeModal !== null && !nativeModal.contains(element))
    || (hidesSiblings && topLevel(element).getAttribute('aria-hidden') === 'true')
    || (pointerless && getComputedStyle(element).pointerEvents === 'none');
  const controls = Array.from(document.querySelectorAll(
    'a[href], button, input:not([type=hidden]), select, textarea, summary, '
    + '[role=button], [role=link], [role=checkbox], [role=radio], [role=tab], '
    + '[role=menuitem], [role=option], [role=switch], [role=textbox], '
    + '[role=combobox]')).slice(0, limit).filter(shown);
  const cover = (dialog) => {
    if (!(dialog instanceof Element) || !shown(dialog) || inert(dialog)) return null;
    const escapable = dialog === nativeModal;
    const declared = escapable || dialog.getAttribute('aria-modal') === 'true';
    const behind = controls.filter((control) => !dialog.contains(control)
      && (declared || inert(control))).length;
    return behind > 0 || declared ? { inert: behind, escapable } : null;
  };
  return {
    dialogs: candidates.map(cover),
    inert: controls.filter(inert).length,
  };
}
