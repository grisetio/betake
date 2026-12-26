
({ maxChars, maxTotal, maxScripts, maxMeta, maxSkipped }) => {
  const state = /^\s*(?:(?:window|self|globalThis)\s*\.\s*)?(__[A-Za-z0-9_]+__)\s*=/;
  const found = [];
  const skipped = [];
  let total = 0;
  for (const script of document.querySelectorAll('script:not([src])')) {
    const type = (script.getAttribute('type') || '').trim().toLowerCase();
    let kind = null;
    if (type === 'application/ld+json') kind = 'json-ld';
    else if (type === 'application/json' || type.endsWith('+json')) kind = 'json';
    else if (['', 'text/javascript', 'application/javascript', 'module'].includes(type)) {
      kind = 'state';
    }
    if (kind === null) continue;
    const text = script.textContent || '';
    const assigned = kind === 'state' ? state.exec(text.slice(0, 256)) : null;
    if (kind === 'state' && !assigned) continue;
    if (
      found.length >= maxScripts ||
      text.length > maxChars ||
      total + text.length > maxTotal
    ) {
      skipped.push([kind, assigned ? assigned[1] : script.id || '', new Blob([text]).size]);
      continue;
    }
    total += text.length;
    found.push([kind, script.id || '', text]);
  }
  const meta = [];
  for (const tag of document.querySelectorAll('meta[name][content]')) {
    if (meta.length >= maxMeta) break;
    const name = tag.getAttribute('name').trim();
    const content = tag.getAttribute('content');
    const size = name.length + content.length;
    if (!name || size > maxChars || total + size > maxTotal) continue;
    total += size;
    meta.push([name, content]);
  }
  return {
    scripts: found,
    meta,
    skipped: { count: skipped.length, latest: skipped.slice(-maxSkipped) },
  };
}
