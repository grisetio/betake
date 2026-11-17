from __future__ import annotations

import math
from collections.abc import Mapping
from functools import cache
from pathlib import Path
from typing import Final, cast

from .driver import (
    DriverBox,
    DriverEmbeddedScript,
    DriverInertness,
    DriverMetaTag,
    DriverModalCover,
    DriverPlacement,
    DriverPoint,
    EmbeddedDataKind,
)
from .protocol import ProtocolError
from .protocol.errors import OBSERVATION_FAILED

READABILITY_PATH: Final[Path] = Path(__file__).with_name("readability.js")
CLICKABLE_SCRIPT: Final[str] = (
    Path(__file__).with_name("firefox_experiment") / "clickable.js"
).read_text(encoding="utf-8")

SEARCH_RESULTS_SCRIPT: Final[str] = r"""
async ({
  resultSelector, linkSelector, titleSelector, snippetSelector, waitMs, stableMs,
}) => {
  const text = (node) => (node ? node.textContent || '' : '');
  const collect = () => Array.from(document.querySelectorAll(resultSelector))
    .map((node) => {
      const link = node.querySelector(linkSelector);
      return {
        href: link ? link.href : null,
        title: text(node.querySelector(titleSelector)),
        snippet: text(node.querySelector(snippetSelector)),
      };
    })
    .filter((item) => item.href);
  const deadline = Date.now() + waitMs;
  let items = collect();
  let stableSince = Date.now();
  while (Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 50));
    const next = collect();
    if (next.length !== items.length) stableSince = Date.now();
    items = next;
    if (items.length > 0 && Date.now() - stableSince >= stableMs) break;
  }
  return items;
}
"""

MAIN_TEXT_NODE_LIMIT: Final[int] = 20_000
MAIN_TEXT_SCRIPT: Final[str] = r"""
async ({ limit, waitMs }) => {
  const CHROME = '[role="banner"], [role="navigation"], [role="contentinfo"], '
    + '[role="dialog"], [role="alertdialog"], nav, dialog';
  const SECTIONING = 'article, aside, main, nav, section, [role="main"], [role="article"]';
  const SKIPPED = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE']);
  const outer = (element) => element.parentElement
    || (element.parentNode instanceof ShadowRoot ? element.parentNode.host : null);
  const own = (element) => element.matches(CHROME)
    || ((element.localName === 'header' || element.localName === 'footer')
      && !outer(element)?.closest(SECTIONING));
  const known = new Map();
  const inChrome = (element) => {
    if (!element || element === document.body) return false;
    if (!known.has(element)) known.set(element, own(element) || inChrome(outer(element)));
    return known.get(element);
  };
  const shown = (element) => element.checkVisibility({ visibilityProperty: true });
  const measure = () => {
    known.clear();
    let text = 0;
    let main = 0;
    let seen = 0;
    const roots = document.body ? [document.body] : [];
    while (roots.length && seen < limit) {
      const walker = document.createTreeWalker(
        roots.pop(), NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT,
      );
      for (let node = walker.nextNode(); node && seen < limit; node = walker.nextNode()) {
        seen += 1;
        if (node.nodeType === Node.ELEMENT_NODE) {
          if (node.shadowRoot) roots.push(node.shadowRoot);
          if (node.localName === 'iframe' && shown(node) && !inChrome(node)) main += 1;
          continue;
        }
        const parent = node.parentElement;
        const length = node.data.trim().length;
        if (!parent || !length || SKIPPED.has(parent.tagName) || !shown(parent)) continue;
        text += length;
        if (!inChrome(parent)) main += length;
      }
    }
    return { text, main, complete: seen < limit };
  };
  const target = (node) => (node.nodeType === Node.ELEMENT_NODE ? node : node.parentElement);
  let changed = false;
  let measured = measure();
  if (measured.main === 0 && measured.complete && waitMs > 0) {
    const observer = new MutationObserver((records) => {
      known.clear();
      changed ||= records.some((record) => !inChrome(target(record.target)));
    });
    observer.observe(document, {
      subtree: true, childList: true, attributes: true, characterData: true,
    });
    const deadline = Date.now() + waitMs;
    try {
      while (measured.main === 0 && measured.complete && Date.now() < deadline) {
        await new Promise((resolve) => setTimeout(resolve, 100));
        measured = measure();
      }
    } finally {
      observer.disconnect();
    }
  }
  const [navigation] = performance.getEntriesByType('navigation');
  const loadedAt = navigation ? navigation.loadEventEnd : 0;
  return {
    ...measured,
    changed,
    loading: document.readyState !== 'complete',
    loadedMs: loadedAt > 0 ? Math.round(performance.now() - loadedAt) : null,
  };
}
"""

_ARTICLE_BODY: Final[str] = r"""
const blocks = new Set([
  'ADDRESS', 'ARTICLE', 'ASIDE', 'BLOCKQUOTE', 'DD', 'DIV', 'DL', 'DT',
  'FIELDSET', 'FIGCAPTION', 'FIGURE', 'FOOTER', 'FORM', 'H1', 'H2', 'H3',
  'H4', 'H5', 'H6', 'HEADER', 'HR', 'LI', 'MAIN', 'NAV', 'OL', 'P', 'SECTION',
  'TABLE', 'TR', 'UL',
]);
const source = document.cloneNode(true);
const displayed = new Map();
const rendered = (element) => {
  let target = element;
  while (target && getComputedStyle(target).display === 'contents') {
    target = target.parentElement;
  }
  if (!target) return true;
  if (!displayed.has(target)) {
    displayed.set(target, target.checkVisibility({ visibilityProperty: true }));
  }
  return displayed.get(target);
};
if (document.body && source.body) {
  const originals = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  const copies = source.createTreeWalker(source.body, NodeFilter.SHOW_TEXT);
  const unseen = [];
  while (originals.nextNode() && copies.nextNode()) {
    const parent = originals.currentNode.parentElement;
    if (parent && !rendered(parent)) unseen.push(copies.currentNode);
  }
  for (const node of unseen) node.remove();
}
let parsed = null;
try {
  parsed = new Readability(source, {
    serializer: (element) => element,
  }).parse();
} catch (error) {
  return null;
}
if (!parsed || !parsed.content) return null;
const solid = (text) => text.replace(/\s+/g, '').length;
const visibleChars = solid(document.body ? document.body.innerText : '');
const lines = [];
let line = '';
const flush = () => {
  const collapsed = line.replace(/\s+/g, ' ').trim();
  if (collapsed && !/^(#+|-|\|)$/.test(collapsed)) lines.push(collapsed);
  line = '';
};
const walk = (node) => {
  if (node.nodeType === Node.TEXT_NODE) {
    line += node.textContent;
    return;
  }
  if (node.nodeType !== Node.ELEMENT_NODE) return;
  const tag = node.nodeName;
  if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT') return;
  if (tag === 'BR') {
    flush();
    return;
  }
  if (tag === 'PRE') {
    flush();
    for (const row of node.textContent.split('\n')) {
      if (row.trim()) lines.push(row.replace(/\s+$/, ''));
    }
    return;
  }
  if (tag === 'A') {
    const target = node.getAttribute('href') || '';
    const label = node.textContent.replace(/\s+/g, ' ').trim();
    if (label && /^https?:/i.test(node.href) && !target.startsWith('#')) {
      line += `[${label}](${node.href})`;
      return;
    }
  }
  const heading = /^H([1-6])$/.exec(tag);
  const block = blocks.has(tag);
  if (block) flush();
  if (heading) line = '#'.repeat(Number(heading[1])) + ' ';
  else if (tag === 'LI') line = '- ';
  for (const child of node.childNodes) walk(child);
  if (tag === 'TD' || tag === 'TH') line += ' | ';
  if (block) flush();
};
walk(parsed.content);
flush();
return {
  title: parsed.title || '',
  text: lines.join('\n'),
  coverage: visibleChars ? solid(parsed.textContent || '') / visibleChars : 0,
};
"""


@cache
def article_script() -> str:
    readability = READABILITY_PATH.read_text(encoding="utf-8")
    return f"() => {{\nconst module = undefined;\n{readability}\n{_ARTICLE_BODY}\n}}"


MEDIA_HELPERS = r"""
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
"""

SAVEABLE_MEDIA_SCRIPT = (
    r"""
({ media, controls, root }) => {
"""
    + MEDIA_HELPERS
    + r"""
  return saveableMedia(media, controls, root);
}
"""
)

RENDERED_PARTS_SCRIPT = (
    r"""
(root, { controls, media, frames }) => {
  if (!root.isConnected) throw new Error('detached');
"""
    + MEDIA_HELPERS
    + r"""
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
"""
)

VISIBILITY_SCRIPT = r"""
(element) => {
  if (!element.isConnected) throw new Error('detached');
  const style = getComputedStyle(element);
  if (style.display === 'none' || style.visibility === 'hidden') return false;
  return element.getClientRects().length > 0;
}
"""

EMBEDDED_DATA_SCRIPT = r"""
({ maxChars, maxTotal, maxScripts, maxMeta }) => {
  const state = /^\s*(?:(?:window|self|globalThis)\s*\.\s*)?__[A-Za-z0-9_]+__\s*=/;
  const found = [];
  let total = 0;
  for (const script of document.querySelectorAll('script:not([src])')) {
    if (found.length >= maxScripts) break;
    const type = (script.getAttribute('type') || '').trim().toLowerCase();
    let kind = null;
    if (type === 'application/ld+json') kind = 'json-ld';
    else if (type === 'application/json' || type.endsWith('+json')) kind = 'json';
    else if (['', 'text/javascript', 'application/javascript', 'module'].includes(type)) {
      kind = 'state';
    }
    if (kind === null) continue;
    const text = script.textContent || '';
    if (kind === 'state' && !state.test(text.slice(0, 256))) continue;
    if (text.length > maxChars || total + text.length > maxTotal) continue;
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
  return { scripts: found, meta };
}
"""

MEDIA_SCRIPT = (
    r"""
(element) => {
  const base = document.baseURI;
"""
    + MEDIA_HELPERS
    + r"""
  const describe = (node, self) => {
    const tag = node.localName;
    if (tag === 'img') {
      const picture = node.parentElement?.localName === 'picture' ? node.parentElement : null;
      const sources = picture
        ? [...picture.children].filter((child) => child.localName === 'source')
        : [];
      return {
        kind: 'image',
        base,
        src: node.getAttribute('src') || '',
        currentSrc: node.currentSrc || '',
        srcsets: [...sources.map((source) => source.getAttribute('srcset') || ''),
          node.getAttribute('srcset') || ''],
        layoutWidth: node.getBoundingClientRect().width,
      };
    }
    if (tag === 'svg') {
      return { kind: 'svg', markup: new XMLSerializer().serializeToString(node) };
    }
    if (tag === 'video') {
      const poster = node.getAttribute('poster');
      return poster ? { kind: 'poster', base, src: poster } : null;
    }
    if (tag === 'canvas') return { kind: 'canvas', self };
    const background = backgroundOf(node);
    return background ? { kind: 'background', base, src: background } : null;
  };
  const own = describe(element, true);
  if (own) return own;
  for (const node of element.querySelectorAll('img, svg, video, canvas')) {
    const found = describe(node, false);
    if (found) return found;
  }
  for (const node of element.querySelectorAll('*')) {
    const background = backgroundOf(node);
    if (background) return { kind: 'background', base, src: background };
  }
  return null;
}
"""
)

LOAD_MEDIA_SCRIPT = r"""
(url) => new Promise((resolve) => {
  const image = new Image();
  image.onload = () => resolve(true);
  image.onerror = () => resolve(false);
  image.src = url;
})
"""

VIEWPORT_SCRIPT = "() => [window.innerWidth, window.innerHeight]"

SCROLL_SCRIPT = "() => [window.scrollX, window.scrollY]"

SAME_ELEMENTS_SCRIPT = r"""
({ known, found }) => {
  const positions = new Map();
  known.forEach((element, index) => {
    if (!positions.has(element)) positions.set(element, index);
  });
  return found.map((element) => positions.has(element) ? positions.get(element) : -1);
}
"""

GEOMETRY_SCRIPT = r"""
({ elements, framed, shown }) => {
  const scroll = [window.scrollX, window.scrollY];
  const root = document.scrollingElement;
  const parentOf = (node) => {
    if (node.assignedSlot) return node.assignedSlot;
    if (node.parentElement) return node.parentElement;
    const parent = node.parentNode;
    return parent instanceof ShadowRoot ? parent.host : null;
  };
  const transparency = new Map();
  const transparent = (node) => {
    if (node === null) return false;
    if (!transparency.has(node)) {
      transparency.set(node, Number(getComputedStyle(node).opacity) === 0
        || transparent(parentOf(node)));
    }
    return transparency.get(node);
  };
  const placements = elements.map((element) => {
    if (!element.isConnected || element.getClientRects().length === 0) return null;
    const rect = element.getBoundingClientRect();
    const within = framed ? [scroll[0], scroll[1]] : [0, 0];
    for (let node = parentOf(element); node; node = parentOf(node)) {
      if (node === root) continue;
      within[0] += node.scrollLeft;
      within[1] += node.scrollTop;
    }
    const page = framed ? [0, 0] : scroll;
    const placement = [
      rect.left + page[0] + within[0], rect.top + page[1] + within[1],
      rect.width, rect.height, rect.left, rect.top, within[0], within[1],
    ];
    if (shown) {
      placement.push(rect.width >= 1 && rect.height >= 1
        && getComputedStyle(element).visibility === 'visible'
        && !transparent(element) ? 1 : 0);
    }
    return placement;
  });
  return [scroll, placements, [window.innerWidth, window.innerHeight]];
}
"""

NEAR_ANIMATIONS_SCRIPT = r"""
({ around, margin, maxMs }) => new Promise((resolve) => {
  const box = around.getBoundingClientRect();
  const near = (animation) => {
    const effect = animation.effect;
    const timing = effect && effect.getComputedTiming();
    if (animation.playState !== 'running' || !timing
      || !Number.isFinite(timing.endTime) || !effect.target) return false;
    const rect = effect.target.getBoundingClientRect();
    return rect.right >= box.left - margin && rect.left <= box.right + margin
      && rect.bottom >= box.top - margin && rect.top <= box.bottom + margin;
  };
  const running = around.isConnected
    ? document.getAnimations().filter(near) : [];
  if (running.length === 0) {
    resolve(true);
    return;
  }
  const limit = setTimeout(() => resolve(false), maxMs);
  Promise.all(running.map((animation) => animation.finished.catch(() => null)))
    .then(() => {
      clearTimeout(limit);
      resolve(true);
    });
})
"""

UNCOVERED_SCRIPT = r"""
(element) => {
  const rect = element.getBoundingClientRect();
  const left = Math.max(rect.left, 0);
  const top = Math.max(rect.top, 0);
  const right = Math.min(rect.right, window.innerWidth);
  const bottom = Math.min(rect.bottom, window.innerHeight);
  if (right <= left || bottom <= top) return false;
  const root = element.getRootNode();
  const probe = typeof root.elementFromPoint === 'function' ? root : document;
  const hit = probe.elementFromPoint((left + right) / 2, (top + bottom) / 2);
  return hit !== null && (element.contains(hit) || hit.contains(element));
}
"""

CLICKABLE_SCAN_BUDGET: Final = 20000

LOOK_FRAME_LIMIT: Final = 16

MIN_MARK_SIDE: Final = 4.0

LOOK_SETTLE_MS: Final = 1500

LOOK_QUIET_MS: Final = 120

LOOK_SETTLE_SCRIPT = r"""
({ quietMs, maxMs }) => new Promise((resolve) => {
  const finite = (animation) => {
    const timing = animation.effect && animation.effect.getComputedTiming();
    return animation.playState === 'running' && timing
      && Number.isFinite(timing.endTime);
  };
  let quietTimer = null;
  const observer = new MutationObserver(() => arm());
  const limitTimer = setTimeout(() => finish(), maxMs);
  const finish = () => {
    observer.disconnect();
    clearTimeout(quietTimer);
    clearTimeout(limitTimer);
    resolve(null);
  };
  const arm = () => {
    clearTimeout(quietTimer);
    quietTimer = setTimeout(() => {
      const running = document.getAnimations().filter(finite);
      if (running.length === 0) {
        finish();
        return;
      }
      Promise.all(running.map((animation) => animation.finished.catch(() => null)))
        .then(() => arm());
    }, quietMs);
  };
  observer.observe(document, {
    subtree: true, childList: true, attributes: true, characterData: true,
  });
  arm();
})
"""

COMPOSED_TREE_HELPERS = r"""
  const parentOf = (node) => node.assignedSlot || node.parentElement
    || (node.parentNode && node.parentNode.host) || null;
  const composedContains = (outer, node) => {
    for (let current = node; current !== null; current = parentOf(current)) {
      if (current === outer) return true;
    }
    return false;
  };
"""

ROW_TEXT_SCAN_CHARS: Final = 120

ROW_TEXT_SCRIPT = (
    r"""
({ elements, limit }) => {
"""
    + COMPOSED_TREE_HELPERS
    + r"""
  const controls = 'a[href], button, input, select, textarea, summary, '
    + '[role=button], [role=link], [role=checkbox], [role=radio], [role=tab], '
    + '[role=menuitem], [role=option], [role=switch], [role=combobox], '
    + '[role=textbox]';
  const holding = new Map();
  for (const element of elements) {
    for (let node = parentOf(element); node !== null; node = parentOf(node)) {
      holding.set(node, (holding.get(node) || 0) + 1);
    }
  }
  const flat = (text) => text.replace(/\s+/g, ' ').trim();
  const shown = (element) => element.checkVisibility({
    visibilityProperty: true, opacityProperty: true });
  return elements.map((element) => {
    let row = null;
    for (let node = parentOf(element); node !== null && holding.get(node) === 1;
      node = parentOf(node)) row = node;
    if (row === null) return null;
    const plain = [];
    const labels = [];
    const walker = row.ownerDocument.createTreeWalker(row, NodeFilter.SHOW_TEXT);
    for (let text = walker.nextNode(); text !== null; text = walker.nextNode()) {
      const holder = text.parentElement;
      if (holder === null || composedContains(element, text) || !shown(holder)) continue;
      const words = flat(text.data);
      if (!words) continue;
      const control = holder.closest(controls);
      (control !== null && composedContains(row, control) ? labels : plain).push(words);
      if (plain.join(' ').length > limit) break;
    }
    return flat((plain.length > 0 ? plain : labels).join(' ')).slice(0, limit) || null;
  });
}
"""
)

CLICKABLES_SCRIPT = (
    r"""
({ marks, limit, budget, root }) => {
"""
    + COMPOSED_TREE_HELPERS
    + CLICKABLE_SCRIPT
    + r"""
  const pointerCursors = new Set(['pointer', 'grab', 'move']);
  const native = betakeClickable.controls;
  const pointer = (element) =>
    element !== null && pointerCursors.has(getComputedStyle(element).cursor);
  const blocking = new Set(marks.filter((mark) => !mark.disabled
    && mark.getAttribute('aria-disabled') !== 'true'));
  const holdsBlocking = new Set();
  for (const mark of blocking) {
    for (let current = mark; current !== null && !holdsBlocking.has(current);
      current = parentOf(current)) holdsBlocking.add(current);
  }
  const unrendered = (control) => {
    const box = control.getBoundingClientRect();
    const look = getComputedStyle(control);
    return box.width < 4 || box.height < 4 || look.visibility === 'hidden'
      || Number(look.opacity) === 0;
  };
  const labelsHiddenChoice = (element) => element.localName === 'label'
    && element.control !== null && element.control.matches(
      'input[type=radio], input[type=checkbox]')
    && !element.control.disabled && unrendered(element.control);
  const width = window.innerWidth;
  const height = window.innerHeight;
  const found = [];
  const foundSet = new Set();
  const insideClaimed = (element) => {
    for (let current = element; current !== null; current = parentOf(current)) {
      if (blocking.has(current) || foundSet.has(current)) return true;
    }
    return false;
  };
  const pending = [root || document.body || document.documentElement];
  let visited = 0;
  while (pending.length > 0 && found.length < limit && visited < budget) {
    const element = pending.pop();
    visited += 1;
    const light = element.children;
    for (let index = light.length - 1; index >= 0; index -= 1) pending.push(light[index]);
    if (element.shadowRoot !== null) {
      const shadow = element.shadowRoot.children;
      for (let index = shadow.length - 1; index >= 0; index -= 1) {
        pending.push(shadow[index]);
      }
    }
    if (element === root || element === document.body
      || element === document.documentElement) continue;
    const style = getComputedStyle(element);
    const clickable = (pointer(element) && !pointer(parentOf(element)))
      || betakeClickable.handles(element)
      || labelsHiddenChoice(element);
    if (!clickable) continue;
    if (element.matches(native) && !element.disabled) continue;
    if (style.visibility === 'hidden' || Number(style.opacity) === 0) continue;
    const rect = element.getBoundingClientRect();
    const left = Math.max(rect.left, 0);
    const top = Math.max(rect.top, 0);
    const right = Math.min(rect.right, width);
    const bottom = Math.min(rect.bottom, height);
    if (right - left < 8 || bottom - top < 8) continue;
    if (holdsBlocking.has(element) || insideClaimed(element)) continue;
    const scope = element.getRootNode();
    const probe = typeof scope.elementFromPoint === 'function' ? scope : document;
    const hit = probe.elementFromPoint((left + right) / 2, (top + bottom) / 2);
    if (hit === null || !(composedContains(element, hit)
      || composedContains(hit, element))) continue;
    found.push(element);
    foundSet.add(element);
  }
  return found;
}
"""
)

INERT_SCAN_LIMIT: Final = 5000

INERTNESS_SCRIPT = r"""
({ dialogs, explicit, limit }) => {
  const body = document.body;
  const root = document.documentElement;
  if (body === null) return { dialogs: dialogs.map(() => null), inert: 0 };
  const candidates = explicit ? dialogs : Array.from(
    document.querySelectorAll('[role=dialog], [role=alertdialog], dialog[open]'));
  const isModal = (element) => {
    try {
      return element.matches(':modal');
    } catch (error) {
      return false;
    }
  };
  const nativeModal = Array.from(document.querySelectorAll('dialog[open]'))
    .find(isModal) || null;
  const pointerless = getComputedStyle(body).pointerEvents === 'none'
    || getComputedStyle(root).pointerEvents === 'none';
  const hidesSiblings = Array.from(body.children)
    .some((child) => child.getAttribute('aria-hidden') === 'true');
  const marked = nativeModal !== null || pointerless || hidesSiblings
    || document.querySelector('[inert]') !== null;
  if (!marked && candidates.length === 0) return { dialogs: [], inert: 0 };
  const shown = (element) => {
    if (!element.isConnected || element.getClientRects().length === 0) return false;
    return getComputedStyle(element).visibility !== 'hidden';
  };
  const topLevel = (element) => {
    let current = element;
    while (current.parentElement !== null && current.parentElement !== body
      && current.parentElement !== root) current = current.parentElement;
    return current;
  };
  const inert = (element) => element.closest('[inert]') !== null
    || (nativeModal !== null && !nativeModal.contains(element))
    || (hidesSiblings && topLevel(element).getAttribute('aria-hidden') === 'true')
    || (pointerless && getComputedStyle(element).pointerEvents === 'none');
  const controls = Array.from(document.querySelectorAll(
    'a[href], button, input:not([type=hidden]), select, textarea, summary, '
    + '[role=button], [role=link], [role=checkbox], [role=radio], [role=tab], '
    + '[role=menuitem], [role=option], [role=switch], [role=textbox], '
    + '[role=combobox]')).slice(0, limit).filter(shown);
  const cover = (dialog) => {
    if (!(dialog instanceof Element) || !shown(dialog) || inert(dialog)) return null;
    const escapable = dialog === nativeModal;
    const declared = escapable || dialog.getAttribute('aria-modal') === 'true';
    const behind = controls.filter((control) => !dialog.contains(control)
      && (declared || inert(control))).length;
    return behind > 0 || declared ? { inert: behind, escapable } : null;
  };
  return {
    dialogs: candidates.map(cover),
    inert: controls.filter(inert).length,
  };
}
"""


def driver_inertness(value: object, dialogs: int | None) -> DriverInertness:
    if not isinstance(value, Mapping):
        raise ProtocolError(OBSERVATION_FAILED, "the browser returned invalid dialogs")
    covers = value.get("dialogs")
    inert = value.get("inert")
    if (
        not isinstance(covers, list)
        or type(inert) is not int
        or (dialogs is not None and len(covers) != dialogs)
    ):
        raise ProtocolError(OBSERVATION_FAILED, "the browser returned invalid dialogs")
    parsed: list[DriverModalCover | None] = []
    for cover in covers:
        if cover is None:
            parsed.append(None)
            continue
        if (
            not isinstance(cover, Mapping)
            or type(cover.get("inert")) is not int
            or type(cover.get("escapable")) is not bool
        ):
            raise ProtocolError(
                OBSERVATION_FAILED, "the browser returned invalid dialogs"
            )
        parsed.append(DriverModalCover(cover["inert"], cover["escapable"]))
    return DriverInertness(tuple(parsed), inert)


BEHIND_DIALOG_SCRIPT = r"""
({ dialog, targets }) => {
  const body = document.body;
  const root = document.documentElement;
  const parentOf = (node) => node.assignedSlot || node.parentElement
    || (node.parentNode && node.parentNode.host) || null;
  const within = (outer, node) => {
    for (let current = node; current !== null; current = parentOf(current)) {
      if (current === outer) return true;
    }
    return false;
  };
  const layer = (element) => {
    let current = element;
    while (parentOf(current) !== null && parentOf(current) !== body
      && parentOf(current) !== root) current = parentOf(current);
    return current;
  };
  const isModal = (element) => {
    try {
      return element.matches(':modal');
    } catch (error) {
      return false;
    }
  };
  const nativeModal = Array.from(document.querySelectorAll('dialog[open]'))
    .find(isModal) || null;
  const pointerless = body !== null && (getComputedStyle(body).pointerEvents === 'none'
    || getComputedStyle(root).pointerEvents === 'none');
  const behind = (target) => {
    if (!(target instanceof Element) || !target.isConnected) return false;
    if (within(dialog, target)) return false;
    if (target.closest('[inert]') !== null) return true;
    if (nativeModal !== null && !within(nativeModal, target)) return true;
    if (pointerless && getComputedStyle(target).pointerEvents === 'none') return true;
    const rect = target.getBoundingClientRect();
    const x = (rect.left + rect.right) / 2;
    const y = (rect.top + rect.bottom) / 2;
    if (rect.width === 0 || rect.height === 0 || x < 0 || y < 0
      || x >= window.innerWidth || y >= window.innerHeight) return false;
    const hit = document.elementFromPoint(x, y);
    if (hit === null || within(target, hit) || within(hit, target)) return false;
    return within(dialog, hit) || !within(layer(hit), target);
  };
  if (!(dialog instanceof Element) || !dialog.isConnected) {
    return targets.map(() => false);
  }
  return targets.map(behind);
}
"""

SAME_ELEMENT_SCRIPT = (
    "({ target, marks }) => marks.flatMap((mark, index) =>"
    " mark === target ? [index] : [])"
)

CLICKABLE_DETAILS_SCRIPT = (
    r"""
(elements, marks) => {
"""
    + COMPOSED_TREE_HELPERS
    + r"""
  return {
    details: elements.map((element) => {
      const rect = element.getBoundingClientRect();
      const image = element.querySelector('img[alt]');
      const label = element.getAttribute('aria-label') || element.getAttribute('title')
        || (image && image.getAttribute('alt')) || element.innerText || '';
      const name = label.replace(/\s+/g, ' ').trim().slice(0, 80);
      return [rect.left, rect.top, rect.width, rect.height, name];
    }),
    absorbed: marks.flatMap((mark, index) =>
      elements.some((element) => composedContains(element, mark)) ? [index] : []),
  };
}
"""
)


def _found_list(found: object, key: str) -> list[object]:
    if not isinstance(found, dict):
        return []
    listed = cast("dict[str, object]", found).get(key)
    return cast("list[object]", listed) if isinstance(listed, list) else []


def embedded_scripts(found: object) -> tuple[DriverEmbeddedScript, ...]:
    kinds = {kind.value: kind for kind in EmbeddedDataKind}
    scripts: list[DriverEmbeddedScript] = []
    for item in _found_list(found, "scripts"):
        if (
            isinstance(item, list)
            and len(item) == 3
            and item[0] in kinds
            and isinstance(item[1], str)
            and isinstance(item[2], str)
        ):
            scripts.append(DriverEmbeddedScript(kinds[item[0]], item[1], item[2]))
    return tuple(scripts)


def meta_tags(found: object) -> tuple[DriverMetaTag, ...]:
    return tuple(
        DriverMetaTag(item[0], item[1])
        for item in _found_list(found, "meta")
        if isinstance(item, list)
        and len(item) == 2
        and isinstance(item[0], str)
        and isinstance(item[1], str)
    )


INPUT_TYPE_SCRIPT = r"""
(element) => {
  if (!element.isConnected) throw new Error('detached');
  if (element.tagName !== 'INPUT') return null;
  const type = element.getAttribute('type');
  return (type && type.trim()) ? type.trim().toLowerCase() : 'text';
}
"""

VALUE_SCRIPT = r"""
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
"""

ATTRIBUTE_SCRIPT = r"""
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
"""

LINK_URL_SCRIPT = r"""
(element) => {
  if (!element.isConnected) throw new Error('detached');
  const tag = element.tagName.toLowerCase();
  if (tag !== 'a' && tag !== 'area') return null;
  if (!element.hasAttribute('href')) return null;
  return element.href;
}
"""

SETTLE_SCRIPT = r"""
({ quietMs, maxMs }) => new Promise((resolve) => {
  let quietTimer = null;
  let observer = null;
  const finish = () => {
    if (observer !== null) observer.disconnect();
    clearTimeout(quietTimer);
    clearTimeout(limitTimer);
    resolve(null);
  };
  const limitTimer = setTimeout(finish, maxMs);
  const arm = () => {
    clearTimeout(quietTimer);
    quietTimer = setTimeout(finish, quietMs);
  };
  const begin = () => {
    observer = new MutationObserver(arm);
    observer.observe(document, {
      subtree: true,
      childList: true,
      attributes: true,
      characterData: true,
    });
    arm();
  };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', begin, { once: true });
  } else {
    begin();
  }
})
"""

PAGE_DATA_WAIT_SECONDS = 1.0

MEDIA_RESPONSE_WAIT_SECONDS = 2.0


def viewport_box(value: object) -> DriverBox:
    if (
        not isinstance(value, list)
        or len(value) != 2
        or not all(type(item) in (int, float) and item > 0 for item in value)
    ):
        raise ProtocolError(
            OBSERVATION_FAILED, "the browser returned an invalid viewport"
        )
    return DriverBox(0.0, 0.0, float(value[0]), float(value[1]))


def scroll_point(value: object) -> DriverPoint:
    if (
        not isinstance(value, list)
        or len(value) != 2
        or not all(type(item) in (int, float) and math.isfinite(item) for item in value)
    ):
        raise ProtocolError(
            OBSERVATION_FAILED, "the browser returned an invalid scroll position"
        )
    return DriverPoint(float(value[0]), float(value[1]))


def driver_placement(value: object) -> DriverPlacement | None:
    if (
        not isinstance(value, list)
        or len(value) not in (8, 9)
        or not all(type(item) in (int, float) and math.isfinite(item) for item in value)
    ):
        return None
    x, y, width, height, view_x, view_y, within_x, within_y = (
        float(item) for item in value[:8]
    )
    return DriverPlacement(
        DriverBox(x, y, width, height),
        DriverPoint(view_x, view_y),
        DriverPoint(within_x, within_y),
        shown=len(value) == 8 or value[8] == 1,
    )


VIEWPORT_ORIGIN_BOX: Final = DriverBox(0.0, 0.0, 0.0, 0.0)


def pixel_aligned(within: DriverBox, region: DriverBox) -> DriverBox:
    left = math.floor(within.x + region.x)
    top = math.floor(within.y + region.y)
    right = math.ceil(within.x + region.x + region.width)
    bottom = math.ceil(within.y + region.y + region.height)
    return DriverBox(left, top, right - left, bottom - top)


def intersect(box: DriverBox | None, area: DriverBox) -> DriverBox | None:
    if box is None:
        return None
    left = max(box.x, area.x)
    top = max(box.y, area.y)
    right = min(box.x + box.width, area.x + area.width)
    bottom = min(box.y + box.height, area.y + area.height)
    if right - left < 1 or bottom - top < 1:
        return None
    return DriverBox(left, top, right - left, bottom - top)
