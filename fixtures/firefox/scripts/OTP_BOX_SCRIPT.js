(field) => {
  if (!field.isConnected) return null;
  let active = document.activeElement;
  while (active?.shadowRoot?.activeElement) active = active.shadowRoot.activeElement;
  return {
    focused: document.hasFocus() && active === field,
    occupied: field.value !== '',
  };
}
