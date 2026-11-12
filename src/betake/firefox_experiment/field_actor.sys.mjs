const TEXT_TYPES = new Set(["", "text", "search", "email", "url", "tel", "password", "number"]);

const focusedIn = document => {
  let element = document.activeElement;
  while (element?.openOrClosedShadowRoot?.activeElement) {
    element = element.openOrClosedShadowRoot.activeElement;
  }
  return element;
};

const takesText = element => {
  if (!element) {
    return false;
  }
  if (element.localName === "input") {
    return TEXT_TYPES.has(element.type) && !element.readOnly && !element.disabled;
  }
  if (element.localName === "textarea") {
    return !element.readOnly && !element.disabled;
  }
  return element.isContentEditable || element.ownerDocument.designMode === "on";
};

const box = rect => [rect.left, rect.top, rect.width, rect.height];

const shown = rect => rect.width > 0 || rect.height > 0 || rect.left !== 0 || rect.top !== 0;

const caretOf = (element, window) => {
  const selection =
    element.localName === "input" || element.localName === "textarea"
      ? element.editor?.selection
      : window.getSelection();
  if (!selection || selection.rangeCount === 0) {
    return null;
  }
  const range = selection.getRangeAt(0).cloneRange();
  range.collapse(selection.direction !== "backward");
  const rect = range.getBoundingClientRect();
  return shown(rect) ? box(rect) : null;
};

export class BetakeFieldParent extends JSWindowActorParent {}

export class BetakeFieldChild extends JSWindowActorChild {
  receiveMessage({ name, data }) {
    if (name === "focused") {
      const element = focusedIn(this.document);
      if (!takesText(element)) {
        return null;
      }
      return {
        password: element.localName === "input" && element.type === "password",
        rect: box(element.getBoundingClientRect()),
        caret: caretOf(element, this.contentWindow),
      };
    }
    if (name === "frame") {
      const element = BrowsingContext.get(data.id)?.embedderElement;
      if (!element || element.ownerDocument !== this.document) {
        return null;
      }
      const rect = element.getBoundingClientRect();
      const style = this.contentWindow.getComputedStyle(element);
      return [
        rect.left + element.clientLeft + parseFloat(style.paddingLeft),
        rect.top + element.clientTop + parseFloat(style.paddingTop),
      ];
    }
    return null;
  }
}
