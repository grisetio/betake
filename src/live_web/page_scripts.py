from __future__ import annotations

from functools import cache
from pathlib import Path
from typing import Final

READABILITY_PATH: Final[Path] = Path(__file__).with_name("readability.js")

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

_ARTICLE_BODY: Final[str] = r"""
const blocks = new Set([
  'ADDRESS', 'ARTICLE', 'ASIDE', 'BLOCKQUOTE', 'DD', 'DIV', 'DL', 'DT',
  'FIELDSET', 'FIGCAPTION', 'FIGURE', 'FOOTER', 'FORM', 'H1', 'H2', 'H3',
  'H4', 'H5', 'H6', 'HEADER', 'HR', 'LI', 'MAIN', 'NAV', 'OL', 'P', 'SECTION',
  'TABLE', 'TR', 'UL',
]);
let parsed = null;
try {
  parsed = new Readability(document.cloneNode(true), {
    serializer: (element) => element,
  }).parse();
} catch (error) {
  return null;
}
if (!parsed || !parsed.content) return null;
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
return { title: parsed.title || '', text: lines.join('\n') };
"""


@cache
def article_script() -> str:
    readability = READABILITY_PATH.read_text(encoding="utf-8")
    return f"() => {{\nconst module = undefined;\n{readability}\n{_ARTICLE_BODY}\n}}"
