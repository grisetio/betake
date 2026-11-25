
(element, name) => {
  if (!element.isConnected) throw new Error('detached');
  const tag = element.tagName.toLowerCase();
  let type = null;
  if (tag === 'input') {
    const raw = element.getAttribute('type');
    type = (raw && raw.trim()) ? raw.trim().toLowerCase() : 'text';
  }
  const value = element.getAttribute(name);
  return { type, value: value === null ? null : String(value) };
}
