"use strict";

function betakeEditor(deepActive, visible, enabled, frame, paste) {
  const SELECTION_SETTLE_MS = 100;
  const clearing = new WeakSet();
  const transformed = new WeakMap();
  const PLACEHOLDERS = [
    "[data-slate-placeholder]",
    ".cm-placeholder",
    "img:is(.cm-widgetBuffer, .ProseMirror-separator):not([src])",
  ].join(", ");
  const BLOCKS = "p, h1, h2, h3, h4, h5, h6, li, blockquote, pre, td, th";

  function isEditor(found) {
    return (
      found.localName !== "input" &&
      found.localName !== "textarea" &&
      found.isContentEditable
    );
  }

  function focused(found) {
    const active = deepActive();
    return (
      found.isConnected &&
      isEditor(found) &&
      document.hasFocus() &&
      active !== null &&
      isEditor(active) &&
      active.contains(found)
    );
  }

  function compatible(kind, other) {
    const field = name => (name === "editor" ? "lines" : name);
    return field(kind) === field(other);
  }

  function preformatted(text) {
    const span = document.createElement("span");
    span.style.whiteSpace = "pre-wrap";
    span.textContent = text;
    return span;
  }

  function spaced(line) {
    const fragment = document.createDocumentFragment();
    for (const part of line.split(/(^ | (?= )|(?<= ) | $)/)) {
      if (part) {
        fragment.append(part === " " ? preformatted(part) : part);
      }
    }
    return fragment;
  }

  function plainTextOnly(found) {
    return found.matches("trix-editor") || Boolean(found.querySelector("[data-block=true]"));
  }

  function preserved(found, text, collapseSpaces = true) {
    if (plainTextOnly(found)) {
      return null;
    }
    if (collapseSpaces && found.querySelector(BLOCKS)) {
      const span = document.createElement("span");
      span.append(spaced(text.replaceAll("\t", "    ")));
      return span.innerHTML;
    }
    return preformatted(text).outerHTML;
  }

  function paragraphs(found, text, collapseSpaces = false) {
    if (!text.includes("\n") || plainTextOnly(found) || !found.querySelector(BLOCKS)) {
      return null;
    }
    const div = document.createElement("div");
    for (const line of text.split("\n")) {
      const p = document.createElement("p");
      p.style.whiteSpace = collapseSpaces ? "normal" : "pre-wrap";
      if (!line) {
        p.append(document.createElement("br"));
      } else if (collapseSpaces) {
        p.textContent = line
          .replaceAll("\t", "    ")
          .replace(/^ |  | $/g, spaces => (spaces.length === 1 ? "\u00a0" : " \u00a0"));
      } else {
        p.append(spaced(line));
      }
      div.append(p);
    }
    return div.innerHTML;
  }

  function snapshot(found) {
    return found.localName === "textarea" ? found.value : found.innerText;
  }

  function contentNodes(found) {
    return document.createTreeWalker(found, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
      acceptNode(node) {
        if (node.nodeType === Node.TEXT_NODE) {
          return /[^\uFEFF]/.test(node.data) ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP;
        }
        if (node.matches(PLACEHOLDERS)) {
          return NodeFilter.FILTER_REJECT;
        }
        if (node.matches("img, hr, video, audio, canvas, iframe, svg, object, embed")) {
          return NodeFilter.FILTER_ACCEPT;
        }
        if (node.contentEditable === "false") {
          if (node.ariaHidden === "true" || getComputedStyle(node).pointerEvents === "none") {
            return NodeFilter.FILTER_REJECT;
          }
          return NodeFilter.FILTER_ACCEPT;
        }
        return NodeFilter.FILTER_SKIP;
      }
    });
  }

  function empty(found) {
    return found.localName === "textarea" ? !found.value : !contentNodes(found).nextNode();
  }

  function matchesBlocks(found, text) {
    while (found.childNodes.length === 1 && found.firstElementChild) {
      found = found.firstElementChild;
    }
    const lines = text.split("\n");
    return (
      found.childNodes.length === lines.length &&
      Array.from(found.childNodes).every((block, i) =>
        block.nodeType === Node.ELEMENT_NODE &&
        getComputedStyle(block).display === "block" &&
        (block.innerText === lines[i] || (!lines[i] && !block.textContent.replaceAll("\uFEFF", "")))
      )
    );
  }

  async function select(found) {
    if (found.localName === "textarea") {
      const current = () => document.hasFocus() && deepActive() === found && !found.readOnly;
      if (current()) {
        found.select();
      }
      return current;
    }
    await frame();
    if (!focused(found)) {
      return null;
    }
    const selection = window.getSelection();
    const nodes = contentNodes(found);
    const first = nodes.nextNode();
    if (first?.nodeType === Node.ELEMENT_NODE && !nodes.nextNode()) {
      const range = document.createRange();
      range.selectNode(first);
      selection.removeAllRanges();
      selection.addRange(range);
    } else {
      selection.selectAllChildren(found);
    }
    const contents = selection.toString();
    await new Promise(resolve => setTimeout(resolve, SELECTION_SETTLE_MS));
    await frame();
    return () =>
      focused(found) &&
      selection.rangeCount === 1 &&
      found.contains(selection.anchorNode) &&
      found.contains(selection.focusNode) &&
      (selection.toString() === contents ||
        selection.getRangeAt(0).toString() === found.textContent);
  }

  async function replace(found, value, insert = paste) {
    if (!visible(found) || !enabled(found)) {
      return false;
    }
    const text = value.replace(/\r\n?/g, "\n");
    const previous = transformed.get(found);
    transformed.delete(found);
    if (!text && focused(found) && empty(found)) {
      return true;
    }
    const selected = await select(found);
    if (!selected?.() || !visible(found) || !enabled(found)) {
      return false;
    }
    if (!text) {
      if (empty(found)) {
        return true;
      }
      clearing.add(found);
      return "backspace";
    }
    const before = snapshot(found);
    let rewritten = false;
    let departed = false;
    const observer = new MutationObserver(() => {
      rewritten = true;
      departed ||= snapshot(found) !== before;
    });
    observer.observe(found, { childList: true, characterData: true, subtree: true });
    try {
      insert({ found, host: deepActive(), text, selected });
      await settle();
    } finally {
      observer.disconnect();
    }
    if (!found.isConnected) {
      return false;
    }
    const after = snapshot(found);
    if (after === text) {
      return true;
    }
    if (!isEditor(found)) {
      return false;
    }
    if (matchesBlocks(found, text)) {
      return true;
    }
    const html = found.innerHTML;
    if (after === before) {
      const repeated = previous?.text === text && previous.html === html;
      if (departed || !focused(found) || (!rewritten && !repeated)) {
        return false;
      }
    }
    transformed.set(found, { text, html });
    return true;
  }

  async function settle() {
    await frame();
    await frame();
  }

  async function cleared(found) {
    if (!clearing.delete(found)) {
      return false;
    }
    await settle();
    return found.isConnected && empty(found);
  }

  return { isEditor, focused, compatible, replace, cleared, preformatted, preserved, paragraphs };
}
