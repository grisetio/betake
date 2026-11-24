(arg) => { const body = document.querySelector("body"); return body === null ? null : ((root, arg) => { const frames = betakePage.frameElements(root); return { frames: frames.map(betakePage.frameIdOf), parts: (
(root, { controls, media, frames }) => {
  if (!root.isConnected) throw new Error('detached');

  const backgroundOf = (node) => {
    const match = /url\(\s*(["']?)(.*?)\1\s*\)/.exec(getComputedStyle(node).backgroundImage);
    return match ? match[2] : null;
  };
  const drawsMedia = (node) => ['img', 'svg', 'canvas'].includes(node.localName)
    || (node.localName === 'video' && node.hasAttribute('poster'))
    || backgroundOf(node) !== null;
  const saveableMedia = (media, controls, root) => media.map((element) =>
    element.isConnected && element !== root
    && !controls.some((control) => control.contains(element))
    && !media.some((other) => other !== element && element.contains(other))
    && (drawsMedia(element) || Array.from(element.querySelectorAll('*')).some(drawsMedia)));

  const controlIndex = new Map(controls.map((control, index) => [control, index]));
  const mediaIndex = new Map();
  saveableMedia(media, controls, root).forEach((saveable, index) => {
    if (saveable) mediaIndex.set(media[index], controls.length + index);
  });
  const marked = [...controls, ...mediaIndex.keys()];
  const containing = new Set();
  for (const control of marked) {
    const ancestors = [];
    let node = control.parentNode;
    while (node && node !== root) {
      ancestors.push(node);
      node = node.parentNode;
    }
    if (node === root) for (const ancestor of ancestors) containing.add(ancestor);
  }
  const output = [];
  let text = '';
  let marks = [];
  let previousBlock = false;
  let joining = false;

  const isBlock = (element) => {
    const display = getComputedStyle(element).display;
    return display !== 'inline' && display !== 'contents';
  };
  const holdsBlock = (element) => Array.from(element.children).some((child) => {
    const display = getComputedStyle(child).display;
    return !display.startsWith('inline') && display !== 'contents' && display !== 'none';
  });
  const visible = (element) => {
    const style = getComputedStyle(element);
    return style.display !== 'none' && style.visibility !== 'hidden';
  };
  const isCell = (element) => getComputedStyle(element).display === 'table-cell';
  const columnValueChars = 32;
  const columnSourceChars = 8192;
  const markable = 'a[href], button, input, select, textarea, img, svg, canvas, video, iframe,'
    + ' frame, object, embed, [role], [tabindex], [aria-label], [contenteditable], [onclick]';
  const flowsInRow = (element) => {
    const style = getComputedStyle(element);
    if (style.visibility === 'hidden') return false;
    if (style.display.endsWith('flex')) return style.flexDirection.startsWith('row');
    if (style.display.endsWith('grid')) return true;
    if (style.display !== 'block') return false;
    return Array.from(element.children).every((child) => {
      const display = getComputedStyle(child).display;
      return display === 'none' || display.startsWith('inline-');
    });
  };
  const hasText = (element) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (node.data.trim()) return true;
    }
    return false;
  };
  const renderedText = (element) => (('innerText' in element
    ? element.innerText
    : element.textContent) || '').trim();
  const columnText = (element) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    let total = 0;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      total += node.data.length;
      if (total > columnSourceChars) return null;
      if (node.data.replace(/\s+/g, ' ').trim().length > columnValueChars) return null;
    }
    return renderedText(element);
  };
  const columnValues = (value) => value.split('\n').map((line) => line.trim()).filter(Boolean);
  const isColumnValue = (value) => value.length <= columnValueChars
    && /^\S+$/.test(value) && /\d/.test(value);
  const stacked = (element) => {
    const range = document.createRange();
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    let first = null;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      range.selectNodeContents(node);
      for (const rect of range.getClientRects()) {
        if (!rect.width || !rect.height) continue;
        if (first === null) first = rect;
        else if (rect.top >= first.top + first.height / 2) return true;
      }
    }
    return false;
  };
  const inert = (node) => {
    if (node.nodeType === Node.TEXT_NODE) return !node.data.trim();
    if (node.nodeType !== Node.ELEMENT_NODE || !visible(node)) return true;
    if (renderedText(node)) return false;
    return [node, ...node.querySelectorAll('*')].every((part) => !visible(part)
      || (!part.matches(markable) && backgroundOf(part) === null));
  };
  const nothingBetween = (children) => {
    const members = new Set(children);
    const last = children[children.length - 1];
    for (let node = children[0]; node !== last; node = node.nextSibling) {
      if (!members.has(node) && !inert(node)) return false;
    }
    return true;
  };
  const holdsRow = new Set();
  const columnLines = (element) => {
    const forward = getComputedStyle(element).direction === 'rtl'
      ? (rect, last) => rect.right <= last.left + 1
      : (rect, last) => rect.left >= last.right - 1;
    const bands = [];
    let band = null;
    let last = null;
    for (const child of element.children) {
      const rect = child.getBoundingClientRect();
      if (!rect.width || !rect.height || !hasText(child)) continue;
      if (band !== null && rect.top < band.bottom - 1 && rect.bottom > band.top + 1) {
        if (!forward(rect, last)) return [];
        band.top = Math.min(band.top, rect.top);
        band.bottom = Math.max(band.bottom, rect.bottom);
      } else if (band === null || rect.top >= band.bottom - 1) {
        band = { top: rect.top, bottom: rect.bottom, members: [] };
        bands.push(band);
      } else {
        return [];
      }
      band.members.push(child);
      last = rect;
    }
    const lines = [];
    for (const { members } of bands) {
      if (members.length < 2) continue;
      const children = [];
      const values = [];
      let fits = true;
      for (const child of members) {
        if (!visible(child)) continue;
        const value = holdsRow.has(child) ? null : columnText(child);
        if (value === '') continue;
        fits = value !== null && columnValues(value).every(isColumnValue);
        if (!fits) break;
        children.push(child);
        values.push(value);
      }
      if (!fits || children.length < 2) continue;
      if (children.filter((child, index) => columnValues(values[index]).length > 1
        && stacked(child)).length < 2) continue;
      if (!nothingBetween(children)) continue;
      lines.push({ row: element, children, values });
    }
    return lines;
  };
  const candidates = [];
  const elements = [root, ...root.getElementsByTagName('*')];
  for (let index = elements.length - 1; index >= 0; index -= 1) {
    const element = elements[index];
    if (element.childElementCount < 2 || !flowsInRow(element)) continue;
    const lines = columnLines(element);
    if (!lines.length) continue;
    candidates.push(...lines);
    for (let node = element; node && !holdsRow.has(node); node = node.parentNode) {
      holdsRow.add(node);
    }
  }
  const atLineEdge = (value, at, step) => {
    let index = step < 0 ? at - 1 : at;
    while (value[index] === ' ' || value[index] === '\t') index += step;
    return index < 0 || index >= value.length || value[index] === '\n';
  };
  const findLine = (value, from, pieces) => {
    const [first, ...rest] = pieces;
    for (let start = value.indexOf(first, from); start >= 0;
      start = value.indexOf(first, start + 1)) {
      if (!atLineEdge(value, start, -1)) continue;
      let end = start + first.length;
      for (const piece of rest) {
        let next = end;
        while (next < value.length && /\s/.test(value[next])) next += 1;
        end = next > end && value.startsWith(piece, next) ? next + piece.length : -1;
        if (end < 0) break;
      }
      if (end >= 0 && atLineEdge(value, end, 1)) return { start, end };
    }
    return null;
  };
  const joined = [];
  let rootText = null;
  if (candidates.length) {
    rootText = root.innerText || '';
    const keyOf = (line) => line.values.join('\0');
    const wanted = new Map();
    for (const line of candidates) wanted.set(keyOf(line), (wanted.get(keyOf(line)) || 0) + 1);
    const found = new Map();
    for (const line of candidates) {
      const key = keyOf(line);
      if (!found.has(key)) {
        let count = 0;
        for (let at = findLine(rootText, 0, line.values); at !== null;
          at = findLine(rootText, at.end, line.values)) count += 1;
        found.set(key, count);
      }
      if (found.get(key) === wanted.get(key)) joined.push(line);
    }
    joined.sort((one, other) => (one.children[0].compareDocumentPosition(other.children[0])
      & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1));
  }
  const rows = new Map();
  const rowAncestors = new Set();
  for (const line of joined) {
    if (!rows.has(line.row)) rows.set(line.row, []);
    rows.get(line.row).push(line);
    for (let node = line.row; node && node !== root.parentNode && !rowAncestors.has(node);
      node = node.parentNode) rowAncestors.add(node);
  }
  const joinedText = (line) => line.values
    .map((value) => columnValues(value).join(' '))
    .join(' | ');
  const shownText = (element) => {
    if (!rowAncestors.has(element)) return element.innerText || '';
    const value = element === root ? rootText : element.innerText || '';
    let result = '';
    let cursor = 0;
    for (const line of joined) {
      if (!element.contains(line.row)) continue;
      const placed = findLine(value, cursor, line.values);
      if (placed === null) continue;
      result += value.slice(cursor, placed.start) + joinedText(line);
      cursor = placed.end;
    }
    return result + value.slice(cursor);
  };
  const cellFollows = (element) => {
    for (let next = element.nextElementSibling; next; next = next.nextElementSibling) {
      if (isCell(next)) return true;
    }
    return false;
  };
  const markEndsText = () => marks.length > 0 && marks[marks.length - 1].at === text.length;
  const breakLine = () => {
    if (joining) {
      if (text && !/[ \n]$/.test(text)) text += ' ';
      return;
    }
    if ((!text || text.endsWith('\n')) && !markEndsText()) return;
    if (marked.length) {
      text = text.replace(/ +$/, '');
      for (const mark of marks) mark.at = Math.min(mark.at, text.length);
    }
    text += '\n';
  };
  const append = (value, block) => {
    if (!value) return;
    if (joining) value = value.replace(/\s*\n\s*/g, ' ');
    if (previousBlock || block) breakLine();
    if (joining && /[ \n]$/.test(text)) value = value.replace(/^ +/, '');
    text += value;
    previousBlock = block;
  };
  const flush = () => {
    const leading = text.length - text.trimStart().length;
    const lead = marks.length ? Math.min(leading, marks[0].at) : leading;
    const last = marks[marks.length - 1];
    const ending = last !== undefined && last.media && last.at === text.length;
    const value = ending ? text.slice(lead) : text.slice(lead).trimEnd();
    let cursor = 0;
    for (const mark of marks) {
      const at = Math.min(Math.max(mark.at - lead, 0), value.length);
      if (at > cursor) output.push({ text: value.slice(cursor, at) });
      output.push({
        control: mark.index, value: mark.value, placeholder: mark.placeholder,
        shown: mark.shown,
      });
      cursor = at;
    }
    if (cursor < value.length) output.push({ text: value.slice(cursor) });
    text = '';
    marks = [];
    previousBlock = false;
  };
  const textOf = (node) => {
    const value = node.textContent || '';
    if (!marked.length) return value;
    const parent = node.parentElement;
    if (parent && getComputedStyle(parent).whiteSpace.startsWith('pre')) return value;
    const collapsed = value.replace(/[ \t\n\r\f]+/g, ' ');
    return !text || /\s$/.test(text) ? collapsed.replace(/^ /, '') : collapsed;
  };
  const labelOf = (element) => {
    const tag = element.tagName.toLowerCase();
    const own = tag === 'input' || tag === 'select' || tag === 'textarea'
      ? ''
      : element.innerText || '';
    const image = element.querySelector('img[alt]');
    const buttonValue = tag === 'input' && ['button', 'reset', 'submit'].includes(element.type)
      ? element.value
      : null;
    const candidates = [
      own,
      element.getAttribute('aria-label'),
      image && image.getAttribute('alt'),
      buttonValue,
      element.getAttribute('title'),
    ];
    for (const candidate of candidates) {
      const label = (candidate || '').replace(/\s+/g, ' ').trim();
      if (label) return label;
    }
    return '';
  };
  const unvalued = new Set([
    'button', 'checkbox', 'file', 'hidden', 'image', 'radio', 'reset', 'submit',
  ]);
  const fieldOf = (element) => {
    const tag = element.tagName;
    if (tag === 'SELECT') {
      if (element.multiple) return {};
      const option = element.selectedOptions[0];
      return { value: option ? option.label : '' };
    }
    if (tag === 'TEXTAREA' || (tag === 'INPUT' && !unvalued.has(element.type))) {
      const field = { placeholder: element.getAttribute('placeholder') || undefined };
      if (element.type !== 'password') field.value = element.value;
      return field;
    }
    const host = element.isContentEditable
      && !(element.parentElement && element.parentElement.isContentEditable);
    if (host && !(element.innerText || '').trim()) return { value: '' };
    return {};
  };
  const visit = (node) => {
    if (node.nodeType === Node.TEXT_NODE) {
      append(textOf(node), false);
      return;
    }
    if (node.nodeType !== Node.ELEMENT_NODE) return;
    const element = node;
    if (!visible(element)) return;
    if (element.tagName === 'BR') {
      breakLine();
      return;
    }
    if (element.matches('iframe, frame')) {
      flush();
      output.push({ frame: frames.indexOf(element) });
      return;
    }
    const hasFrame = element.querySelector('iframe, frame') !== null;
    const index = controlIndex.get(element);
    const cell = isCell(element);
    if (index !== undefined && !hasFrame) {
      const block = !cell && !getComputedStyle(element).display.startsWith('inline');
      const label = labelOf(element);
      if (label) {
        append(label, block);
      } else if (previousBlock || block) {
        breakLine();
        previousBlock = block;
      }
      marks.push({ at: text.length, index, ...fieldOf(element) });
    } else if (mediaIndex.has(element) && !hasFrame) {
      const block = !cell && isBlock(element);
      const start = text.length;
      const holding = containing.has(element);
      if (holding) {
        if (block) breakLine();
        for (const child of element.childNodes) visit(child);
      } else {
        append(shownText(element), !cell && (block || holdsBlock(element)));
      }
      const shown = text.slice(start);
      if (!shown && (previousBlock || block)) {
        breakLine();
      } else if (!shown && /\n +$/.test(text)) {
        text = text.replace(/ +$/, '');
        for (const mark of marks) mark.at = Math.min(mark.at, text.length);
      }
      const closed = shown.endsWith('\n');
      marks.push({
        at: closed ? text.length - 1 : text.length, index: mediaIndex.get(element),
        media: true, shown,
      });
      if (holding && block) breakLine();
      previousBlock = block;
    } else if (!hasFrame && !containing.has(element)) {
      append(shownText(element), !cell && (isBlock(element) || holdsBlock(element)));
    } else if (!hasFrame && rows.has(element)) {
      const block = !cell && isBlock(element);
      if (block) breakLine();
      const lineOf = new Map();
      for (const line of rows.get(element)) {
        for (const child of line.children) lineOf.set(child, line);
      }
      let open = null;
      let seen = 0;
      for (const child of element.childNodes) {
        const line = lineOf.get(child);
        if (line !== undefined && open === null) {
          breakLine();
          joining = true;
          open = line;
        } else if (line !== undefined) {
          text = text.replace(/ +$/, '');
          for (const mark of marks) mark.at = Math.min(mark.at, text.length);
          text += ' | ';
          previousBlock = false;
        }
        visit(child);
        if (line !== undefined && (seen += 1) === open.children.length) {
          joining = false;
          open = null;
          seen = 0;
          previousBlock = true;
        }
      }
      if (block) breakLine();
      previousBlock = block;
    } else {
      const block = !cell && isBlock(element);
      if (block) breakLine();
      for (const child of element.childNodes) visit(child);
      if (block) breakLine();
      previousBlock = block;
    }
    if (cell && cellFollows(element)) {
      text += '\t';
      previousBlock = false;
    }
  };

  for (const child of root.childNodes) visit(child);
  flush();
  return output;
}
)(root, { ...arg, frames }) }; })(body, arg); }