from __future__ import annotations

from functools import cache
from pathlib import Path
from typing import Final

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
