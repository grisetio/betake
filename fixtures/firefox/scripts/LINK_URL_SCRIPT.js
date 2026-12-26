(element) => {
  if (!element.isConnected) throw new Error('detached');
  const tag = element.tagName.toLowerCase();
  const roles = new Set([
    'alert', 'alertdialog', 'application', 'article', 'banner', 'blockquote',
    'button', 'caption', 'cell', 'checkbox', 'code', 'columnheader', 'combobox',
    'complementary', 'contentinfo', 'definition', 'deletion', 'dialog',
    'directory', 'document', 'emphasis', 'feed', 'figure', 'form', 'generic',
    'grid', 'gridcell', 'group', 'heading', 'img', 'insertion', 'link', 'list',
    'listbox', 'listitem', 'log', 'main', 'mark', 'marquee', 'math', 'meter',
    'menu', 'menubar', 'menuitem', 'menuitemcheckbox', 'menuitemradio',
    'navigation', 'none', 'note', 'option', 'paragraph', 'presentation',
    'progressbar', 'radio', 'radiogroup', 'region', 'row', 'rowgroup',
    'rowheader', 'scrollbar', 'search', 'searchbox', 'separator', 'slider',
    'spinbutton', 'status', 'strong', 'subscript', 'superscript', 'switch',
    'tab', 'table', 'tablist', 'tabpanel', 'term', 'textbox', 'time', 'timer',
    'toolbar', 'tooltip', 'tree', 'treegrid', 'treeitem',
  ]);
  const explicit = (element.getAttribute('role') || '')
    .split(' ')
    .map((token) => token.trim())
    .find((token) => roles.has(token)) || null;
  if (tag === 'img' && (explicit === null || explicit === 'img' || explicit === 'none' || explicit === 'presentation')) {
    const url = element.currentSrc || element.src;
    if (!url) return null;
    const inline = /^data:[^,]{0,100}/i.exec(url);
    return inline ? `${inline[0]},...` : url;
  }
  if ((tag !== 'a' && tag !== 'area') || (explicit !== null && explicit !== 'link' && explicit !== 'none' && explicit !== 'presentation')) return null;
  if (!element.hasAttribute('href')) return null;
  return element.href;
}
