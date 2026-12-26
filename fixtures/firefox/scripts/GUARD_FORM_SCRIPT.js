(element, guardEncoding) => {
  if (!element.isConnected || element.ownerDocument !== document) return false;
  const form = ['input', 'textarea', 'select', 'button'].includes(element.localName)
    ? element.form
    : element.closest('form');
  if (guardEncoding && !form) return false;
  if (betakePage.guardedDocument !== document) {
    const read = name => Object.getOwnPropertyDescriptor(Document.prototype, name).get.call(document);
    const head = read('head');
    if (!head || read('contentType') !== 'text/html') return false;
    const policy = Document.prototype.createElement.call(document, 'meta');
    policy.httpEquiv = 'Content-Security-Policy';
    policy.content = "form-action 'none'";
    head.appendChild(policy);
    policy.remove();
    betakePage.guardedDocument = document;
  }
  if (guardEncoding) {
    const method = Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, 'method');
    method.set.call(form, 'post');
    if (method.get.call(form) !== 'post') return false;
    const root = element.getRootNode();
    const roots = betakePage.guardedRoots ??= new WeakSet();
    if (!roots.has(root)) {
      root.addEventListener('submit', event => event.preventDefault(), false);
      root.addEventListener('formdata', event => {
        const owner = event.target;
        if (method.get.call(owner) === 'post' &&
            !Array.from(root.querySelectorAll('button[formmethod],input[formmethod]'))
              .some(control => control.form === owner && control.formMethod === 'get')) return;
        const data = event.formData;
        for (const key of new Set(data.keys())) data.delete(key);
      }, true);
      roots.add(root);
    }
  }
  return true;
}
