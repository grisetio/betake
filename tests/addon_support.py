from __future__ import annotations

import json
import shutil
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import cast

from tests.hang_guard import HANG_GUARD_SECONDS

UBLOCK_PATH_ENV = "BETAKE_UBLOCK_ORIGIN_PATH"
CONSENT_O_MATIC_PATH_ENV = "BETAKE_CONSENT_O_MATIC_PATH"

RULES_FIXTURE = (
    Path(__file__).resolve().parent.parent
    / "fixtures"
    / "consent-o-matic"
    / "onetrust-rules.json"
)
UPSTREAM_RULE_LIST = (
    "https://raw.githubusercontent.com/cavi-au/Consent-O-Matic/master/rules-list.json"
)
RULES_PATH = "/rules-list.json"
FIXTURE_PATH = "/fixtures/onetrust"
CONSENT_RECORD_PATH = "/consent"
PHISHING_LIST_KEY = "curben-phishing"
PHISHING_LIST_PATH = "/filters/phishing.txt"
PHISHING_LIST = b"! Title: Loopback phishing fixture\n||phishing.invalid^\n"

NON_ESSENTIAL_CATEGORIES = (
    "functional",
    "performance",
    "storage",
    "marketing",
    "targeting",
)

UBLOCK_ASSETS = Path("assets") / "assets.json"
UBLOCK_REMOTE_KEYS = ("cdnURLs", "patchURLs")
REMOTE_SCHEMES = ("http://", "https://")
UBLOCK_PROBE_SCRIPT = "betake-probe.js"
UBLOCK_PROBE_TEMPLATE = """\
const origin = "ORIGIN";
const report = (phase, query) =>
  fetch(`${origin}/addon/${phase}${query}`, { cache: "no-store" }).catch(() => {});
report("start", "");
while (!self.µBlock || !self.µBlock.isReadyPromise) {
  await new Promise((resolve) => setTimeout(resolve, 50));
}
await self.µBlock.isReadyPromise;
await report("ready", `?filtering=${self.µBlock.readyToFilter === true}`);
const shipped = await (await fetch("/assets/assets.json")).json();
const { userSettings, userSettingsDefault } = self.µBlock;
await report("lists", `?${new URLSearchParams({
  selected: JSON.stringify(self.µBlock.selectedFilterLists),
  defaults: JSON.stringify(self.µBlock.autoSelectRegionalFilterLists(shipped)),
  changed: JSON.stringify(
    Object.keys(userSettingsDefault).filter(
      (name) => JSON.stringify(userSettings[name]) !== JSON.stringify(userSettingsDefault[name])
    )
  ),
})}`);
"""
UBLOCK_PROBE_REFERENCE = (
    f'<script src="{UBLOCK_PROBE_SCRIPT}" type="module"></script>\n'
)

CONSENT_PROBE_TEMPLATE = """\
(() => {
  const origin = "ORIGIN";
  const report = (phase, query = "") =>
    fetch(`${origin}/addon/${phase}${query}`, { cache: "no-store" }).catch(() => {});
  report("consent-start");
  const createTab = chrome.tabs.create.bind(chrome.tabs);
  chrome.tabs.create = (properties, callback) =>
    createTab(properties, (tab) => {
      report("consent-onboarding", `?rejected=${Boolean(chrome.runtime.lastError)}`);
      if (callback) callback(tab);
    });
  browser.tabs.onCreated.addListener(() => report("tab-created"));
  browser.windows.onCreated.addListener(() => report("window-created"));
  let last = "";
  setInterval(async () => {
    const [tabs, windows] = await Promise.all([
      browser.tabs.query({}),
      browser.windows.getAll(),
    ]);
    const census = `?tabs=${tabs.length}&windows=${windows.length}`;
    if (census !== last) {
      last = census;
      report("census", census);
    }
  }, 250);
})();
"""

ONETRUST_CATEGORIES = (
    ("functional", "Functional Cookies"),
    ("performance", "Performance Cookies"),
    ("storage", "Information storage and access"),
    ("marketing", "Marketing Cookies"),
    ("targeting", "Targeting Cookies"),
)


def onetrust_page() -> str:
    items = "".join(
        f'<div class="category-item" data-category="{key}">'
        f'<div class="category-header">{label}</div>'
        '<button type="button" class="category-menu-switch-handler">Details</button>'
        '<div class="ot-switch">'
        f'<input type="checkbox" class="category-switch-handler" id="ot-{key}" checked>'
        f'<label for="ot-{key}"><span>Enabled</span></label>'
        "</div></div>"
        for key, label in ONETRUST_CATEGORIES
    )
    return (
        "<!doctype html><html><head><title>OneTrust fixture</title></head><body>"
        "<main><h1>Loopback article</h1><p>Article text.</p></main>"
        '<div id="onetrust-consent-sdk">'
        '<div id="onetrust-banner-sdk" role="region">'
        "<p>We use cookies to personalise content and measure traffic.</p>"
        '<button type="button" id="onetrust-pc-btn-handler">Cookie Settings</button>'
        '<button type="button" id="onetrust-accept-btn-handler">Accept All</button>'
        '<div id="onetrust-pc-sdk" class="otPcCenter" style="display:none">'
        '<div class="category-item" data-category="necessary">'
        '<div class="category-header">Strictly Necessary Cookies</div>'
        "<p>Always active</p></div>"
        f"{items}"
        '<button type="button" class="save-preference-btn-handler">'
        "Confirm My Choices</button>"
        "</div></div></div>"
        "<script>"
        "const categories=()=>Object.fromEntries("
        "[...document.querySelectorAll('#onetrust-pc-sdk .category-item')].map("
        "(item)=>{const box=item.querySelector('input');"
        "return [item.dataset.category,box===null?true:box.checked];}));"
        "const record=(phase)=>fetch('/consent',{method:'POST',"
        "headers:{'Content-Type':'application/json'},"
        "body:JSON.stringify({phase,categories:categories()})});"
        "const consentSdk=document.getElementById('onetrust-consent-sdk');"
        "const settings=document.getElementById('onetrust-pc-sdk');"
        "document.getElementById('onetrust-pc-btn-handler').addEventListener("
        "'click',()=>{settings.style.display='block';});"
        "document.getElementById('onetrust-accept-btn-handler').addEventListener("
        "'click',()=>{for(const box of document.querySelectorAll("
        "'#onetrust-pc-sdk input'))box.checked=true;"
        "record('saved');consentSdk.style.display='none';});"
        "document.querySelector('.save-preference-btn-handler').addEventListener("
        "'click',()=>{record('saved').then(()=>{"
        "document.cookie='OptanonAlertBoxClosed=1; Max-Age=86400';});"
        "consentSdk.style.display='none';});"
        "record('presented');"
        "</script></body></html>"
    )


class RecordingServer:
    def __init__(self) -> None:
        self._condition = threading.Condition()
        self._requests: list[str] = []
        self._consents: list[dict[str, object]] = []
        recorder = self
        rules = RULES_FIXTURE.read_bytes()
        page = onetrust_page().encode()

        class Handler(BaseHTTPRequestHandler):
            def respond(self, content_type: str, body: bytes) -> None:
                self.send_response(200)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                with recorder._condition:
                    recorder._requests.append(self.path)
                    recorder._condition.notify_all()
                if self.path == RULES_PATH:
                    self.respond("application/json", rules)
                elif self.path == FIXTURE_PATH:
                    self.respond("text/html; charset=utf-8", page)
                elif self.path == PHISHING_LIST_PATH:
                    self.respond("text/plain; charset=utf-8", PHISHING_LIST)
                else:
                    self.respond(
                        "text/html; charset=utf-8", b"<html><body>ok</body></html>"
                    )

            def do_POST(self) -> None:
                body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
                with recorder._condition:
                    recorder._requests.append(self.path)
                    if self.path == CONSENT_RECORD_PATH:
                        recorder._consents.append(json.loads(body))
                    recorder._condition.notify_all()
                self.respond("application/json", b"{}")

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def port(self) -> int:
        return int(self._server.server_address[1])

    @property
    def origin(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def url(self, path: str) -> str:
        return f"{self.origin}{path}"

    def requests(self, prefix: str = "") -> list[str]:
        with self._condition:
            return [path for path in self._requests if path.startswith(prefix)]

    def count(self, prefix: str) -> int:
        return len(self.requests(prefix))

    def consents(self, phase: str) -> list[dict[str, object]]:
        with self._condition:
            return [record for record in self._consents if record["phase"] == phase]

    def wait_for_count(self, prefix: str, expected: int, timeout: float) -> bool:
        deadline = time.monotonic() + timeout
        with self._condition:
            while sum(1 for p in self._requests if p.startswith(prefix)) < expected:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return False
                self._condition.wait(remaining)
            return True

    def wait_for_consent(self, phase: str, timeout: float) -> bool:
        deadline = time.monotonic() + timeout
        with self._condition:
            while not any(record["phase"] == phase for record in self._consents):
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return False
                self._condition.wait(remaining)
            return True

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(HANG_GUARD_SECONDS)


def copy_addon(source: Path, destination: Path) -> Path:
    shutil.copytree(source, destination, copy_function=shutil.copyfile)
    destination.chmod(0o700)
    for directory in destination.rglob("*"):
        if directory.is_dir():
            directory.chmod(0o700)
    return destination


def local_contents(urls: object) -> list[str]:
    listed = [urls] if isinstance(urls, str) else list(cast("list[str]", urls))
    return [url for url in listed if not url.startswith(REMOTE_SCHEMES)]


def offline_ublock_assets(destination: Path, phishing_list_url: str) -> None:
    path = destination / UBLOCK_ASSETS
    assets = cast("dict[str, dict[str, object]]", json.loads(path.read_text("utf-8")))
    for asset in assets.values():
        for key in UBLOCK_REMOTE_KEYS:
            asset.pop(key, None)
        local = local_contents(asset.get("contentURL", []))
        if local:
            asset["contentURL"] = local
        else:
            asset["off"] = True
    assets[PHISHING_LIST_KEY]["contentURL"] = phishing_list_url
    path.write_text(json.dumps(assets), encoding="utf-8")


def offline_ublock(source: Path, destination: Path, phishing_list_url: str) -> Path:
    copy_addon(source, destination)
    offline_ublock_assets(destination, phishing_list_url)
    return destination


def instrumented_ublock(source: Path, destination: Path, origin: str) -> Path:
    offline_ublock(source, destination, origin + PHISHING_LIST_PATH)
    (destination / UBLOCK_PROBE_SCRIPT).write_text(
        UBLOCK_PROBE_TEMPLATE.replace("ORIGIN", origin), encoding="utf-8"
    )
    background = destination / "background.html"
    markup = background.read_text(encoding="utf-8")
    background.write_text(
        markup.replace("</body>", UBLOCK_PROBE_REFERENCE + "</body>"),
        encoding="utf-8",
    )
    return destination


def instrumented_consent_addon(source: Path, destination: Path, origin: str) -> Path:
    copy_addon(source, destination)
    replaced = 0
    for script in destination.glob("*.js"):
        text = script.read_text(encoding="utf-8")
        replaced += text.count(UPSTREAM_RULE_LIST)
        script.write_text(
            text.replace(UPSTREAM_RULE_LIST, origin + RULES_PATH), encoding="utf-8"
        )
    if not replaced:
        raise RuntimeError("Consent-O-Matic no longer names its upstream rule list")
    service = destination / "service.js"
    service.write_text(
        CONSENT_PROBE_TEMPLATE.replace("ORIGIN", origin)
        + service.read_text(encoding="utf-8"),
        encoding="utf-8",
    )
    return destination
