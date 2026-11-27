
(element) => {
  if (!element.isConnected) throw new Error('detached');
  const tag = element.tagName.toLowerCase();
  if (tag !== 'a' && tag !== 'area') return null;
  if (!element.hasAttribute('href')) return null;
  return element.href;
}
