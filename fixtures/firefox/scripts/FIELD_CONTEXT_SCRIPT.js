(element) => {
  if (!element.isConnected) throw new Error('detached');
  const getter = (prototype, name) => Object.getOwnPropertyDescriptor(prototype, name).get;
  const formAction = getter(HTMLFormElement.prototype, 'action');
  const formMethod = getter(HTMLFormElement.prototype, 'method');
  const hasAttribute = Element.prototype.hasAttribute;
  const prototypes = Object.assign(Object.create(null), {
    button: HTMLButtonElement.prototype,
    input: HTMLInputElement.prototype,
  });
  const typed = (control) => {
    try {
      return getter(prototypes[control.localName], 'type').call(control);
    } catch (error) {
      return null;
    }
  };
  const tag = element.localName;
  const inputType = tag === 'input' ? (typed(element) || '') : tag;
  const owner = ['input', 'textarea', 'select', 'button'].includes(tag)
    ? element.form
    : element.closest('form');
  const actions = [];
  const methods = [];
  if (owner) {
    actions.push(formAction.call(owner));
    methods.push(hasAttribute.call(owner, 'method') ? formMethod.call(owner) : 'default-get');
    const overrides = element.getRootNode().querySelectorAll(
      'button[formaction],button[formmethod],input[formaction],input[formmethod]'
    );
    for (const control of overrides) {
      if (control.form !== owner) continue;
      const prototype = prototypes[control.localName];
      const type = prototype ? typed(control) : null;
      const submits = control.localName === 'button'
        ? type === 'submit'
        : ['submit', 'image'].includes(type);
      if (!submits) continue;
      if (hasAttribute.call(control, 'formaction')) {
        actions.push(getter(prototype, 'formAction').call(control));
      }
      if (hasAttribute.call(control, 'formmethod')) {
        methods.push(getter(prototype, 'formMethod').call(control));
      }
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
  const sandboxedAncestry = () => {
    for (let view = window; view !== view.top; view = view.parent) {
      let host = null;
      try {
        host = view.frameElement;
      } catch (error) {
        return true;
      }
      if (host === null || hasAttribute.call(host, 'sandbox')) return true;
    }
    return false;
  };
  const sandboxed = self.origin === 'null' || sandboxedAncestry();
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
