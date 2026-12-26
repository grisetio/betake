const lazy = {};
ChromeUtils.defineESModuleGetters(lazy, {
  ExtensionProcessScript: "resource://gre/modules/ExtensionProcessScript.sys.mjs",
  LoginFormState: "resource://gre/modules/LoginManagerChild.sys.mjs",
  LoginManagerChild: "resource://gre/modules/LoginManagerChild.sys.mjs",
  Logic: "resource://gre/modules/LoginManager.shared.sys.mjs",
});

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

const SCROLLABLE = new Set(["auto", "scroll", "overlay"]);
const OUT_OF_FLOW = new Set(["absolute", "fixed"]);
const OWN_INPUT = new Set([
  "iframe",
  "frame",
  "object",
  "embed",
  "input",
  "textarea",
  "select",
  "video",
  "audio",
]);
const POINTING = /^(?:wheel|mousewheel|dommousescroll|mozmousepixelscroll|scroll|pointer|mouse|touch|gesture|moz\w*gesture)/i;
const ELEMENT_NODE = 1;
const DOCUMENT_FRAGMENT_NODE = 11;

const deepestAt = (document, [x, y]) => {
  let found = document.elementFromPoint(x, y);
  while (found?.openOrClosedShadowRoot) {
    const inner = found.openOrClosedShadowRoot.elementFromPoint(x, y);
    if (!inner || inner === found) {
      break;
    }
    found = inner;
  }
  return found;
};

const eventParent = node => {
  if (node.nodeType === DOCUMENT_FRAGMENT_NODE) {
    return node.host ?? null;
  }
  return node.assignedSlot ?? node.parentNode;
};

const scrollContainer = style =>
  SCROLLABLE.has(style.overflowX) || SCROLLABLE.has(style.overflowY);

const hasScrollRange = (element, style) =>
  (SCROLLABLE.has(style.overflowY) && element.scrollTopMax > element.scrollTopMin) ||
  (SCROLLABLE.has(style.overflowX) && element.scrollLeftMax > element.scrollLeftMin);

const chainsScroll = style =>
  style.overscrollBehaviorX === "auto" && style.overscrollBehaviorY === "auto";

const scrollsItself = (element, window) => {
  const { documentElement, body } = element.ownerDocument;
  if (element === body) {
    const root = window.getComputedStyle(documentElement);
    if (root.overflowX === "visible" && root.overflowY === "visible") {
      return false;
    }
  }
  const style = window.getComputedStyle(element);
  return hasScrollRange(element, style) || (scrollContainer(style) && !chainsScroll(style));
};

const scrollRoute = (hit, window) => {
  const passed = [];
  const root = hit.ownerDocument.documentElement;
  for (let node = hit; node && node !== root; node = eventParent(node)) {
    if (node.nodeType === ELEMENT_NODE) {
      if (OWN_INPUT.has(node.localName)) {
        return null;
      }
      if (scrollsItself(node, window)) {
        return { scroller: node, passed };
      }
    }
    passed.push(node);
  }
  return { scroller: root, passed };
};

const pointedAt = node =>
  Services.els.getListenerInfoFor(node).some(info => POINTING.test(info.type));

const outOfFlow = (node, window) =>
  node.nodeType === ELEMENT_NODE &&
  OUT_OF_FLOW.has(window.getComputedStyle(node).position);

const panAlike = (document, window, points) => {
  const inside = ([x, y]) =>
    Number.isFinite(x) &&
    Number.isFinite(y) &&
    x >= 0 &&
    y >= 0 &&
    x < window.innerWidth &&
    y < window.innerHeight;
  if (points.length !== 2 || !points.every(inside)) {
    return false;
  }
  const routes = points.map(point => {
    const hit = deepestAt(document, point);
    return hit ? scrollRoute(hit, window) : null;
  });
  if (routes.some(route => route === null)) {
    return false;
  }
  const [{ scroller }, other] = routes;
  if (scroller !== other.scroller) {
    return false;
  }
  const viewport = scroller === document.documentElement;
  const shared = new Set(routes[0].passed.filter(node => other.passed.includes(node)));
  return routes.every(({ passed }) =>
    passed.every(
      node =>
        (shared.has(node) || !pointedAt(node)) && (viewport || !outOfFlow(node, window))
    )
  );
};

const PASTE_COMMAND = "cmd_pasteTransferable";
const PASTED_FLAVOR = "text/plain";

const transferableOf = (formats, loadContext) => {
  const transferable = Cc["@mozilla.org/widget/transferable;1"].createInstance(
    Ci.nsITransferable
  );
  transferable.init(loadContext);
  for (const [flavor, value] of formats) {
    const data = Cc["@mozilla.org/supports-string;1"].createInstance(Ci.nsISupportsString);
    data.data = value;
    transferable.addDataFlavor(flavor);
    transferable.setTransferData(flavor, data);
  }
  return transferable;
};

const paste = (docShell, text, html = null, preferHtml = false) => {
  if (!docShell.isCommandEnabled(PASTE_COMMAND)) {
    return false;
  }
  const formats = [[PASTED_FLAVOR, text]];
  if (html) {
    formats.push(["text/html", html]);
    if (preferHtml) {
      formats.reverse();
    }
  }
  const params = Cu.createCommandParams();
  params.setISupportsValue(
    "transferable",
    transferableOf(formats, docShell.QueryInterface(Ci.nsILoadContext))
  );
  docShell.doCommandWithParams(PASTE_COMMAND, params);
  return true;
};

const ONE_TIME_CODE = "one-time-code";
const NO_LOGIN = { role: "none", username: null, password: null };

const loginOf = (element, window) => {
  if (!HTMLInputElement.isInstance(element)) {
    return NO_LOGIN;
  }
  if (element.getAutocompleteInfo()?.fieldName === ONE_TIME_CODE) {
    return { ...NO_LOGIN, role: ONE_TIME_CODE };
  }
  try {
    const [username, password] = lazy.LoginManagerChild.forWindow(window)
      .stateForDocument(element.ownerDocument)
      .getUserNameAndPasswordFields(element);
    if (element.hasBeenTypePassword) {
      const role = lazy.Logic.isProbablyANewPasswordField(element)
        ? "new-password"
        : "current-password";
      return { role, username, password: element };
    }
    if (element === username) {
      return { role: "username", username, password };
    }
  } catch (error) {
    return NO_LOGIN;
  }
  return NO_LOGIN;
};

const pairedIn = login =>
  login.role === "username" ? login.password !== null : login.username !== null;

const fillField = (field, value) => {
  if (typeof value !== "string" || !field || field.disabled || field.readOnly) {
    return false;
  }
  if (field.value !== value) {
    field.setUserInput(value);
  }
  lazy.LoginFormState._highlightFilledField(field);
  return true;
};

const fill = (element, login, { username, password, code }) => {
  if (login.role === ONE_TIME_CODE) {
    return fillField(element, code);
  }
  const filled = [
    fillField(login.username, username),
    fillField(login.password, password),
  ];
  return filled.includes(true);
};

export class BetakeFieldParent extends JSWindowActorParent {}

const sameSiteAsTop = ({ browsingContext, docShell, document }) => {
  if (browsingContext === browsingContext.top) {
    return true;
  }
  const loadInfo = docShell?.currentDocumentChannel?.loadInfo;
  const principal = document.nodePrincipal;
  if (!loadInfo || loadInfo.isThirdPartyContextToTopWindow || !principal.isContentPrincipal) {
    return false;
  }
  try {
    const own = principal.URI.spec;
    return [false, true]
      .map(foreignAncestor => ChromeUtils.getPartitionKeyFromURL(own, own, foreignAncestor))
      .includes(document.cookieJarSettings.partitionKey);
  } catch (error) {
    return false;
  }
};

export class BetakeFieldChild extends JSWindowActorChild {
  loginOf(element) {
    return sameSiteAsTop(this) ? loginOf(element, this.contentWindow) : NO_LOGIN;
  }

  receiveMessage({ name, data }) {
    if (name === "focused") {
      const element = focusedIn(this.document);
      if (!takesText(element)) {
        return null;
      }
      const login = this.loginOf(element);
      return {
        password: element.localName === "input" && element.type === "password",
        rect: box(element.getBoundingClientRect()),
        caret: caretOf(element, this.contentWindow),
        login: login.role,
        paired: pairedIn(login),
      };
    }
    if (name === "fill") {
      const element = focusedIn(this.document);
      return fill(element, this.loginOf(element), data);
    }
    if (name === "replaceEditor") {
      const extension = lazy.ExtensionProcessScript.getExtensionChild(data.extensionId);
      const sandbox = extension.getContext(this.contentWindow).sandbox;
      const replace = Cu.evalInSandbox("betakeInputContent.replaceEditor", sandbox);
      const insert = Cu.exportFunction((html, preferHtml) => {
        if (Date.now() < data.deadline) {
          paste(this.docShell, data.text, html, preferHtml);
        }
      }, sandbox);
      return replace(Cu.cloneInto(data.target, sandbox), data.text, insert);
    }
    if (name === "paste") {
      return typeof data.text === "string"
        ? paste(this.docShell, data.text)
        : false;
    }
    if (name === "pan") {
      return panAlike(this.document, this.contentWindow, data.points);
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
