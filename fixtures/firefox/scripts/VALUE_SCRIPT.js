
(element) => {
  if (!element.isConnected) throw new Error('detached');
  const tag = element.tagName.toLowerCase();
  let type = null;
  if (tag === 'input') {
    const raw = element.getAttribute('type');
    type = (raw && raw.trim()) ? raw.trim().toLowerCase() : 'text';
  }
  if (tag === 'select') {
    const selected = element.selectedOptions && element.selectedOptions[0];
    return { type, value: selected ? String(selected.value) : '' };
  }
  if (tag === 'input' || tag === 'textarea') {
    return { type, value: element.value == null ? '' : String(element.value) };
  }
  return { type, value: null };
}
