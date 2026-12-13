(element, arg) => {
  if (!element.isConnected) throw new Error('detached');
  const via = arg?.via ?? 'auto';
  const tag = element.localName;
  const role = (element.getAttribute('role') || '').trim().toLowerCase();
  const button = tag === 'button'
    || (tag === 'input' && ['button', 'submit', 'reset', 'image'].includes(element.type));
  const trigger = button
    || ['button', 'menuitem', 'menuitemcheckbox', 'menuitemradio'].includes(role)
    || (tag === 'a' && !element.hasAttribute('href'));
  if (via === 'clipboard' || (via === 'auto' && trigger)) {
    return { action: 'clipboard', masked: false, value: null };
  }
  if (button || (tag === 'input' && ['checkbox', 'radio', 'file', 'hidden'].includes(element.type))) {
    return { action: 'dom', masked: false, value: null };
  }
  let value;
  if (tag === 'input' || tag === 'textarea') {
    const prototype = tag === 'input' ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
    value = Object.getOwnPropertyDescriptor(prototype, 'value')?.get?.call(element) ?? element.value;
  } else {
    value = (element.textContent ?? '').trim();
  }
  const masked = /[•*●·∗▪■]{3,}/.test(value)
    || (/^[•*●·∗▪■\s]+$/.test(value) && /\S/.test(value));
  return { action: 'dom', masked, value: masked ? null : value };
}
