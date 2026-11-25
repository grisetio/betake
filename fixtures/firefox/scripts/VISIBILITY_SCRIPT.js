
(element) => {
  if (!element.isConnected) throw new Error('detached');
  const style = getComputedStyle(element);
  if (style.display === 'none' || style.visibility === 'hidden') return false;
  return element.getClientRects().length > 0;
}
