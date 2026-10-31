from __future__ import annotations

import argparse
import json
import plistlib
import shlex
import shutil
import sys
import tempfile
import time
import urllib.parse
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any

from benchmark.real_chrome.pipe import Browser, ProtocolError, Tab
from benchmark.real_chrome.site import PAGE_HOST, FixtureSite

UBOL_ID = "ddkjiahejlhfcafbddmgiahcphecmpfh"
CONSENT_O_MATIC_ID = "mdjildafknihdffpkfmmpnpoiajfjnjd"
WEB_STORE_UPDATE = "https://clients2.google.com/service/update2/crx"
LISTED = (
    "http://securepubads.g.doubleclick.net:{port}/tag/js/gpt.js",
    "http://pagead2.googlesyndication.com:{port}/pagead/js/adsbygoogle.js",
    "http://pixel.quantserve.com:{port}/quant.js",
    "http://www.googletagmanager.com:{port}/gtag/js",
    "http://ib.adnxs.com:{port}/px.gif",
    "http://sb.scorecardresearch.com:{port}/beacon.js",
    "http://static.criteo.net:{port}/js/ld/publishertag.js",
    "http://c.amazon-adsystem.com:{port}/aax2/apstag.js",
    "http://cdn.taboola.com:{port}/libtrc/loader.js",
    "http://widgets.outbrain.com:{port}/outbrain.js",
    "http://static.hotjar.com:{port}/c/hotjar.js",
    "http://z.moatads.com:{port}/moatad.js",
    "http://fastlane.rubiconproject.com:{port}/a/api/fastlane.json",
    "http://cdn.mxpnl.com:{port}/libs/mixpanel.js",
    "http://ads.pubmatic.com:{port}/AdServer/js/pwt.js",
)
CONTROLS = (
    "http://cdn.example.net:{port}/npm/lib.js",
    "http://ajax.googleapis.com:{port}/ajax/libs/jquery.js",
    "http://images.example.org:{port}/photo.gif",
)
COSMETIC_CONTROLS = ("#control-box", "#cookie-banner")
NETWORK_METHODS = ("policy-home", "external-home", "web-store")
WEB_STORE_DETAIL = "https://chromewebstore.google.com/detail/{id}"
ADD_BUTTON = "Add to Chrome"
REJECT_BUTTON = "Reject all"


def button_centre(label: str) -> str:
    pattern = json.dumps(label)
    return (
        "(() => { const b = [...document.querySelectorAll('button')]"
        f".find(e => e.textContent.trim().toLowerCase().includes({pattern}.toLowerCase())"
        " && e.getBoundingClientRect().width > 0);"
        " if (!b) return null; b.scrollIntoView({block: 'center'}); const r = b.getBoundingClientRect();"
        " return {x: r.x + r.width / 2, y: r.y + r.height / 2, text: b.textContent.trim(),"
        " href: location.href}; })()"
    )


UBOL_MODES = {"basic": 1, "optimal": 2, "complete": 3}
DEEP_TEXT = (
    "(() => { const out = []; const walk = n => { if (n.shadowRoot) walk(n.shadowRoot);"
    " for (const c of n.childNodes) { if (c.nodeType === 3) out.push(c.textContent.trim()); else walk(c); } };"
    " walk(document.body); const text = out.filter(Boolean).join(' ');"
    " return [...text.matchAll(/(ExtensionInstall[A-Za-z]*|ExtensionSettings) (?!Not set).{0,300}/g)]"
    ".map(m => m[0]).concat([text.slice(0, 900)]); })()"
)


def fixture_hosts() -> list[str]:
    return sorted(
        {urllib.parse.urlsplit(u).hostname or "" for u in (*LISTED, *CONTROLS)}
        | {PAGE_HOST}
    )


def routing_switches(keep_proxy: bool) -> list[str]:
    hosts = fixture_hosts()
    rules = ", ".join(f"MAP {host} 127.0.0.1" for host in hosts)
    switches = [f"--host-resolver-rules={rules}"]
    if keep_proxy:
        switches.append("--proxy-bypass-list=" + ";".join(hosts))
    return switches


METHODS = (
    "none",
    "load-extension",
    "cdp-unsafe",
    "cdp-plain",
    "policy-home",
    "external-home",
    "web-store",
)
EXTENSION_TARGETS = ("service_worker", "background_page")


def blocking_url(site: FixtureSite, run: str, host: str = PAGE_HOST) -> str:
    resources = json.dumps([*LISTED, *CONTROLS])
    page = site.url("blocking.html", run).replace("://127.0.0.1:", f"://{host}:", 1)
    return page + "&resources=" + urllib.parse.quote(resources)


def score(report: Mapping[str, Any] | None) -> dict[str, Any]:
    if not report:
        return {"error": "no report"}
    resources = report.get("resources") or {}
    listed = {url: resources.get(url) for url in LISTED}
    controls = {url: resources.get(url) for url in CONTROLS}
    hidden = report.get("hidden") or {}
    return {
        "listedBlocked": sum(1 for state in listed.values() if state != "loaded"),
        "listedTotal": len(LISTED),
        "controlsLoaded": sum(1 for state in controls.values() if state == "loaded"),
        "controlsTotal": len(CONTROLS),
        "hidden": sorted(
            k
            for k, v in hidden.items()
            if k not in COSMETIC_CONTROLS and (v is True or v == "removed")
        ),
        "hiddenTotal": len([k for k in hidden if k not in COSMETIC_CONTROLS]),
        "controlsHidden": sorted(
            k for k in COSMETIC_CONTROLS if hidden.get(k) in (True, "removed")
        ),
        "listedLoaded": sorted(
            url for url, state in listed.items() if state == "loaded"
        ),
    }


def server_hits(requests: Sequence[Mapping[str, Any]]) -> list[str]:
    return sorted(
        {f"{r['host'].split(':', 1)[0]}{r['path'].split('?', 1)[0]}" for r in requests}
    )


def force_list_plist(extension_ids: Sequence[str]) -> bytes:
    return plistlib.dumps(
        {
            "ExtensionInstallForcelist": [
                f"{i};{WEB_STORE_UPDATE}" for i in extension_ids
            ]
        }
    )


def external_extension(extension_id: str) -> tuple[str, bytes]:
    return f"{extension_id}.json", json.dumps(
        {"external_update_url": WEB_STORE_UPDATE}
    ).encode()


def extension_targets(browser: Browser) -> list[dict[str, str]]:
    return [
        {"type": t["type"], "url": t["url"], "title": t.get("title", "")}
        for t in browser.call("Target.getTargets")["targetInfos"]
        if t["url"].startswith("chrome-extension://")
    ]


def set_ubol_mode(browser: Browser, extension_id: str, mode: str) -> Any:
    tab = Tab(
        browser, f"chrome-extension://{extension_id}/dashboard.html", close_others=False
    )
    time.sleep(2)
    message = json.dumps({"what": "setDefaultFilteringMode", "level": UBOL_MODES[mode]})
    level = tab.evaluate(f"chrome.runtime.sendMessage({message})")
    time.sleep(2)
    browser.call("Target.closeTarget", {"targetId": tab.target})
    return level


def click(tab: Tab, point: Mapping[str, Any]) -> None:
    for kind in ("mousePressed", "mouseReleased"):
        tab.call(
            "Input.dispatchMouseEvent",
            {
                "type": kind,
                "x": point["x"],
                "y": point["y"],
                "button": "left",
                "clickCount": 1,
            },
        )


def wait_button(tab: Tab, label: str, timeout: float) -> Any:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        time.sleep(1)
        try:
            found = tab.read(button_centre(label))
        except ProtocolError:
            found = None
        if found:
            return found
    return None


def web_store_install(browser: Browser, extension_id: str) -> dict[str, Any]:
    tab = Tab(browser, WEB_STORE_DETAIL.format(id=extension_id), close_others=False)
    outcome: dict[str, Any] = {}
    time.sleep(3)
    if "consent." in str(tab.read("location.host")):
        outcome["consent"] = wait_button(tab, REJECT_BUTTON, 10)
        if outcome["consent"]:
            click(tab, outcome["consent"])
    outcome["button"] = wait_button(tab, ADD_BUTTON, 30)
    if outcome["button"]:
        click(tab, outcome["button"])
        time.sleep(12)
        outcome["buttonAfter"] = tab.read(
            "[...document.querySelectorAll('button')].map(b => b.textContent.trim()).filter(Boolean).slice(0, 12)"
        )
    outcome["targets"] = extension_targets(browser)
    browser.call("Target.closeTarget", {"targetId": tab.target})
    return outcome


def chrome_attempt(
    binary: Path,
    switches: Sequence[str],
    environment: Mapping[str, str],
    method: str,
    extensions: Sequence[Path],
    work: Path,
    home: Path | None,
    settle: float,
    ubol_mode: str | None = None,
) -> dict[str, Any]:
    profile = Path(tempfile.mkdtemp(prefix="ext-", dir=work))
    keep_proxy = method not in NETWORK_METHODS
    extra: list[str] = routing_switches(keep_proxy)
    environment = dict(environment)
    result: dict[str, Any] = {"method": method}
    if method == "load-extension":
        extra.append("--load-extension=" + ",".join(str(p) for p in extensions))
        extra.append("--disable-features=DisableLoadExtensionCommandLineSwitch")
    if method == "cdp-unsafe":
        extra.append("--enable-unsafe-extension-debugging")
    if method in ("policy-home", "external-home"):
        if home is None:
            raise ValueError(f"{method} needs a scratch home")
        environment["CFFIXED_USER_HOME"] = str(home)
        ids = [UBOL_ID, CONSENT_O_MATIC_ID]
        if method == "policy-home":
            preferences = home / "Library" / "Preferences"
            preferences.mkdir(parents=True, exist_ok=True)
            (preferences / "com.google.Chrome.plist").write_bytes(force_list_plist(ids))
        else:
            folder = (
                home
                / "Library"
                / "Application Support"
                / "Google"
                / "Chrome"
                / "External Extensions"
            )
            folder.mkdir(parents=True, exist_ok=True)
            for extension_id in ids:
                name, body = external_extension(extension_id)
                (folder / name).write_bytes(body)
    switches = [
        s for s in switches if keep_proxy or not s.startswith("--proxy-server")
    ] + extra
    result["switches"] = switches
    try:
        with FixtureSite(accept_ch=False) as site:
            browser = Browser(binary, profile, switches, environment)
            browser.start()
            try:
                if method in ("cdp-unsafe", "cdp-plain"):
                    loaded = []
                    for path in extensions:
                        try:
                            loaded.append(
                                browser.call(
                                    "Extensions.loadUnpacked", {"path": str(path)}
                                )
                            )
                        except ProtocolError as error:
                            loaded.append({"error": str(error)})
                    result["loadUnpacked"] = loaded
                if method == "web-store":
                    result["webStore"] = web_store_install(browser, UBOL_ID)
                time.sleep(settle)
                if (
                    ubol_mode
                    and result.get("loadUnpacked")
                    and "id" in result["loadUnpacked"][0]
                ):
                    result["ubolMode"] = set_ubol_mode(
                        browser, result["loadUnpacked"][0]["id"], ubol_mode
                    )
                result["targetsBefore"] = extension_targets(browser)
                run = f"{method}-{int(time.time())}"
                tab = Tab(browser, blocking_url(site, run))
                result["report"] = site.wait_for(f"{run}-blocking", 30)
                result["score"] = score(result["report"])
                result["hits"] = server_hits(site.third_party())
                result["targetsAfter"] = extension_targets(browser)
                if method in ("policy-home", "external-home"):
                    tab.navigate("chrome://policy")
                    time.sleep(4)
                    result["policyPage"] = tab.read(DEEP_TEXT)
                    tab.navigate("chrome://extensions")
                    time.sleep(2)
                    result["extensionsPage"] = tab.read(
                        "document.querySelector('extensions-manager') ? 'manager' : document.body.innerText.slice(0, 500)"
                    )
            finally:
                browser.close()
        return result
    finally:
        shutil.rmtree(profile, ignore_errors=True)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.real_chrome.extensions")
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--label", required=True)
    parser.add_argument("--switches", default="--headless")
    parser.add_argument("--env", action="append", nargs=2, default=[])
    parser.add_argument("--extension", action="append", type=Path, default=[])
    parser.add_argument("--method", action="append", choices=METHODS)
    parser.add_argument("--home", type=Path)
    parser.add_argument("--settle", type=float, default=8.0)
    parser.add_argument("--ubol-mode", choices=tuple(UBOL_MODES))
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    arguments.work.mkdir(parents=True, exist_ok=True)
    arguments.out.mkdir(parents=True, exist_ok=True)
    for method in arguments.method or METHODS:
        try:
            result = chrome_attempt(
                arguments.binary,
                shlex.split(arguments.switches),
                dict(arguments.env),
                method,
                [p.resolve() for p in arguments.extension],
                arguments.work.resolve(),
                arguments.home.resolve() if arguments.home else None,
                arguments.settle,
                arguments.ubol_mode,
            )
        except (ProtocolError, TimeoutError) as error:
            result = {"method": method, "error": str(error)}
        suffix = f"-{arguments.ubol_mode}" if arguments.ubol_mode else ""
        path = arguments.out / f"{arguments.label}-{method}{suffix}.json"
        path.write_text(json.dumps(result, indent=1) + "\n")
        print(
            json.dumps(
                {
                    "method": method,
                    "score": result.get("score"),
                    "targets": result.get("targetsAfter"),
                    "loadUnpacked": result.get("loadUnpacked"),
                    "ubolMode": result.get("ubolMode"),
                    "error": result.get("error"),
                }
            ),
            flush=True,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
