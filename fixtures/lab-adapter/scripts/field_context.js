(element) => {
  if (!element.isConnected) throw new Error('detached');
  const getter = (prototype, name) => Object.getOwnPropertyDescriptor(prototype, name).get;
  const formAction = getter(HTMLFormElement.prototype, 'action');
  const formMethod = getter(HTMLFormElement.prototype, 'method');
  const formElements = getter(HTMLFormElement.prototype, 'elements');
  const tag = element.localName;
  const raw = (element.getAttribute('type') || '').trim().toLowerCase();
  const inputType = tag === 'input' ? (raw || 'text') : tag;
  const owner = ['input', 'textarea', 'select', 'button'].includes(tag)
    ? element.form
    : element.closest('form');
  const actions = [];
  const methods = [];
  if (owner) {
    actions.push(formAction.call(owner));
    methods.push(formMethod.call(owner));
    for (const control of formElements.call(owner)) {
      const submits = (control.localName === 'button'
        && (control.getAttribute('type') || 'submit').trim().toLowerCase() === 'submit')
        || (control.localName === 'input'
          && ['submit', 'image'].includes((control.getAttribute('type') || '').trim().toLowerCase()));
      if (!submits) continue;
      if (control.hasAttribute('formaction')) actions.push(control.formAction);
      if (control.hasAttribute('formmethod')) methods.push(control.formMethod);
    }
  }
  const transparent = (node) => {
    for (let current = node; current; current = current.parentElement) {
      if (Number(getComputedStyle(current).opacity) === 0) return true;
    }
    return false;
  };
  const style = getComputedStyle(element);
  const rect = element.getBoundingClientRect();
  const visible = style.display !== 'none' && style.visibility === 'visible'
    && element.getClientRects().length > 0 && rect.width >= 1 && rect.height >= 1
    && !transparent(element);
  let unoccluded = false;
  if (visible) {
    const left = Math.max(rect.left, 0);
    const top = Math.max(rect.top, 0);
    const right = Math.min(rect.right, window.innerWidth);
    const bottom = Math.min(rect.bottom, window.innerHeight);
    if (right > left && bottom > top) {
      const root = element.getRootNode();
      const probe = typeof root.elementFromPoint === 'function' ? root : document;
      const hit = probe.elementFromPoint((left + right) / 2, (top + bottom) / 2);
      unoccluded = hit !== null && (element === hit || element.contains(hit)
        || (hit.localName === 'label' && hit.control === element));
    }
  }
  const frame = window.frameElement;
  const sandboxed = self.origin === 'null' || (frame !== null && frame.hasAttribute('sandbox'));
  return {
    document_origin: self.origin,
    sandboxed,
    actions,
    methods: methods.map((method) => String(method).toLowerCase()),
    has_form: owner !== null,
    input_type: inputType,
    autocomplete: (element.getAttribute('autocomplete') || '').trim().toLowerCase(),
    visible,
    unoccluded,
  };
}
