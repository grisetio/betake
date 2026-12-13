(arg) => {
  const limit = arg?.limit ?? 64;
  const encoder = new TextEncoder();
  const candidates = [];
  const inputTypes = new Set(['text', 'password', 'search', 'url', 'email', 'tel']);
  const codeTags = new Set(['code', 'pre', 'samp', 'kbd']);
  const monospace = (element) =>
    /mono|courier|consolas|menlo/i.test(getComputedStyle(element).fontFamily);
  const parentOf = (node) => node.assignedSlot || node.parentElement
    || (node.parentNode && node.parentNode.host) || null;
  const visible = (element) => {
    const style = getComputedStyle(element);
    if (style.display === 'none' || style.visibility !== 'visible') return false;
    const box = element.getBoundingClientRect();
    if (box.width <= 0 || box.height <= 0) return false;
    const focusable = !element.matches(':disabled')
      && (element.tabIndex >= 0 || element.hasAttribute('tabindex') || element.isContentEditable);
    for (let node = element; node; node = parentOf(node)) {
      if (node.hasAttribute('inert') || Number(getComputedStyle(node).opacity) === 0
          || (!focusable && node.getAttribute('aria-hidden') === 'true')) return false;
    }
    return true;
  };
  const kindOf = (element) => {
    const tag = element.localName;
    if (tag === 'input') {
      if (inputTypes.has(element.type)) return 'input';
      return ['button', 'submit'].includes(element.type) ? 'button' : null;
    }
    if (tag === 'textarea') return 'input';
    if (codeTags.has(tag)) return tag === 'pre' ? 'pre' : 'code';
    const role = (element.getAttribute('role') || '').trim().toLowerCase();
    if (tag === 'button' || role === 'button') return 'button';
    if (/^h[1-6]$/.test(tag) || role === 'heading') return 'heading';
    if ((tag === 'dialog' && element.open) || role === 'dialog' || role === 'alertdialog') return 'dialog';
    if (!element.childElementCount && element.firstChild && monospace(element)) return 'text';
    return null;
  };
  const compact = (value) => value.replace(/\p{Cf}/gu, '').replace(/[\s\p{Cc}]+/gu, ' ').trim();
  const redactWord = (word) => {
    if (/^.{16}/u.test(word)) return '[redacted]';
    if (!/^.{8}/u.test(word)) return word;
    const core = word.replace(/^[.,:;!?()[\]{}"'«»“”‘’]+|[.,:;!?()[\]{}"'«»“”‘’]+$/gu, '');
    const mixed = core.includes('-') && /\p{Lu}/u.test(core) && /\p{Ll}/u.test(core);
    return !core || /[^\p{L}-]/u.test(core) || mixed ? '[redacted]' : word;
  };
  const holdsValue = (node) => codeTags.has(node.localName)
    || node.matches('input, textarea') || monospace(node);
  const labelText = (node) => {
    if (node.nodeType === Node.TEXT_NODE) return node.data;
    if (!(node instanceof Element) || node.matches('script, style, template')) return '';
    if (holdsValue(node)) return '[redacted]';
    return Array.from(node.childNodes, labelText).join('');
  };
  const values = new Set();
  const labelledByText = (element) => {
    const ids = (element.getAttribute('aria-labelledby') || '').trim().split(/\s+/).filter(Boolean);
    if (!ids.length) return '';
    const root = element.getRootNode();
    if (!root || typeof root.getElementById !== 'function') return '';
    return compact(ids.map((id) => {
      const target = root.getElementById(id);
      return target ? labelText(target) : '';
    }).join(' '));
  };
  const labelOf = (element, kind) => {
    if (monospace(element)) return '[redacted]';
    const aria = compact(element.getAttribute('aria-label') || '');
    let label = aria;
    if (!label && kind === 'dialog') {
      label = labelledByText(element);
    } else if (!label) {
      label = compact(element.localName === 'input' ? element.value : labelText(element));
    }
    if (!label) return null;
    if (aria) {
      for (const child of element.querySelectorAll('*')) {
        if (!holdsValue(child)) continue;
        const text = compact(child.matches('input, textarea') ? child.value : child.textContent);
        if (text) label = label.replaceAll(text, '[redacted]');
      }
    }
    for (const value of values) label = label.replaceAll(value, '[redacted]');
    const redacted = label.replace(/\S+/gu, redactWord);
    return Array.from(redacted).slice(0, 64).join('') || null;
  };
  const blocks = new WeakSet();
  for (const target of betakePage.composedQuery(document, '*')) {
    if (candidates.length >= limit) break;
    const kind = kindOf(target);
    if (!kind || !visible(target)) continue;
    if (kind === 'button' || kind === 'heading' || kind === 'dialog') {
      candidates.push({
        target, kind, byte_len: null, multiline: false, masked: false, command_like: false,
        label: null,
      });
      continue;
    }
    const raw = kind === 'input' ? target.value : (target.textContent ?? '').trim();
    if (!raw) continue;
    if (target.localName === 'code' && blocks.has(target.parentElement)
        && target.parentElement.textContent.trim() === raw) continue;
    if (kind === 'pre') blocks.add(target);
    const byte_len = encoder.encode(raw).length;
    if (kind === 'text' && byte_len < 8) continue;
    const value = compact(raw);
    if (byte_len >= 8 && value) values.add(value);
    const masked = /[•*●·∗▪■]{3,}/.test(raw)
      || (/^[•*●·∗▪■\s]+$/.test(raw) && /\S/.test(raw));
    const command_like = /^(?:curl|wget|export|set|gh|aws|docker|kubectl|npm|npx|pip|ssh|scp|git|http:\/\/|https:\/\/)\b/i.test(raw)
      || /\b(?:Authorization:|Bearer\s|X-API-Key:)/i.test(raw);
    candidates.push({
      target, kind, byte_len, multiline: raw.includes('\n'), masked, command_like, label: null,
    });
  }
  for (const candidate of candidates) {
    if (candidate.byte_len === null) candidate.label = labelOf(candidate.target, candidate.kind);
  }
  return { candidates };
}
