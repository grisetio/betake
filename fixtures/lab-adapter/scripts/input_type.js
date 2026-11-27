
(element) => {
  if (!element.isConnected) throw new Error('detached');
  if (element.tagName !== 'INPUT') return null;
  const type = element.getAttribute('type');
  return (type && type.trim()) ? type.trim().toLowerCase() : 'text';
}
