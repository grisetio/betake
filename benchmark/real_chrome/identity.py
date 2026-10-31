from __future__ import annotations

import argparse
import json
import shlex
import shutil
import sys
import tempfile
import time
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any

from benchmark.real_chrome.pipe import Browser, ProtocolError, Tab
from benchmark.real_chrome.site import FixtureSite, client_hints

OPENINGS = ("undriven", "navigate", "create-url", "ua-override", "auto-override")
READY = "E15 identity ready"
CHROME_BRANDS = ("Google Chrome", "Chromium", "Not")
HIGH_ENTROPY = (
    "architecture",
    "bitness",
    "model",
    "platformVersion",
    "fullVersionList",
    "uaFullVersion",
    "wow64",
    "formFactors",
)
NATIVE_METADATA = (
    "(async () => { const d = navigator.userAgentData;"
    " const h = await d.getHighEntropyValues("
    + json.dumps(list(HIGH_ENTROPY))
    + "); return {...h, userAgent: navigator.userAgent, platform: navigator.platform,"
    " brands: d.brands, mobile: d.mobile, uaPlatform: d.platform}; })()"
)
WORKER_TYPES = ("worker", "shared_worker", "service_worker", "iframe", "page")


def override_params(user_agent: str, brands: list[dict[str, str]], full: str) -> dict:
    major = full.split(".", 1)[0]
    return {
        "userAgent": user_agent,
        "platform": "MacIntel",
        "userAgentMetadata": {
            "brands": [{"brand": b["brand"], "version": major} for b in brands],
            "fullVersionList": [{"brand": b["brand"], "version": full} for b in brands],
            "fullVersion": full,
            "platform": "macOS",
            "platformVersion": "26.5.0",
            "architecture": "arm",
            "model": "",
            "mobile": False,
            "bitness": "64",
            "wow64": False,
        },
    }


def native_override(native: Mapping[str, Any]) -> dict[str, Any]:
    return {
        "userAgent": str(native["userAgent"]).replace("HeadlessChrome/", "Chrome/"),
        "platform": native["platform"],
        "userAgentMetadata": {
            "brands": native["brands"],
            "fullVersionList": native["fullVersionList"],
            "fullVersion": native["uaFullVersion"],
            "platform": native["uaPlatform"],
            "platformVersion": native["platformVersion"],
            "architecture": native["architecture"],
            "model": native["model"],
            "mobile": native["mobile"],
            "bitness": native["bitness"],
            "wow64": native["wow64"],
            "formFactors": native["formFactors"],
        },
    }


def override_on_attach(browser: Browser, params: Mapping[str, Any]) -> list[str]:
    attached: list[str] = []

    def listener(event: dict[str, Any]) -> None:
        if event.get("method") != "Target.attachedToTarget":
            return
        info = event["params"]["targetInfo"]
        session = event["params"]["sessionId"]
        attached.append(info["type"])
        domain = "Emulation" if info["type"] in ("page", "iframe") else "Network"
        browser.send(f"{domain}.setUserAgentOverride", params, session)
        browser.send(
            "Target.setAutoAttach",
            {"autoAttach": True, "waitForDebuggerOnStart": True, "flatten": True},
            session,
        )
        browser.send("Runtime.runIfWaitingForDebugger", None, session)

    browser.listeners.append(listener)
    return attached


def chrome_brand_list(not_brand: str = "Not)A;Brand") -> list[dict[str, str]]:
    return [{"brand": not_brand}, {"brand": "Chromium"}, {"brand": "Google Chrome"}]


def headless_traces(report: Mapping[str, Any]) -> list[str]:
    traces = [f"page:{s}" for s in report.get("headlessStrings", [])]
    for kind, facts in (report.get("workers") or {}).items():
        if isinstance(facts, Mapping) and "headless" in json.dumps(facts).lower():
            traces.append(f"worker:{kind}")
    for name, value in (report.get("requestHints") or {}).items():
        if "headless" in value.lower():
            traces.append(f"header:{name}")
    return traces


def worker_mismatches(report: Mapping[str, Any]) -> dict[str, list[str]]:
    page = {
        "userAgent": report.get("userAgent"),
        "platform": report.get("platform"),
        "brands": report.get("brands"),
        "webdriver": report.get("webdriver"),
    }
    out: dict[str, list[str]] = {}
    for kind, facts in (report.get("workers") or {}).items():
        if not isinstance(facts, Mapping):
            out[kind] = [str(facts)]
            continue
        differ = [key for key, value in page.items() if facts.get(key) != value]
        if differ:
            out[kind] = differ
    return out


def opening(
    binary: Path,
    switches: Sequence[str],
    environment: Mapping[str, str],
    mode: str,
    run: str,
    work: Path,
) -> dict[str, Any]:
    profile = Path(tempfile.mkdtemp(prefix="id-", dir=work))
    result: dict[str, Any] = {"mode": mode, "switches": list(switches)}
    try:
        with FixtureSite() as site:
            url = site.url("identity.html", run)
            if mode == "undriven":
                browser = Browser(binary, profile, switches, environment, url=url)
                browser.start()
                try:
                    result["report"] = site.wait_for(f"{run}-identity", 40)
                finally:
                    browser.close()
            else:
                browser = Browser(binary, profile, switches, environment)
                browser.start()
                try:
                    version = browser.call("Browser.getVersion")
                    result["version"] = version
                    if mode == "auto-override":
                        probe = Tab(browser, site.url("identity-worker.js", "native"))
                        time.sleep(1)
                        native = probe.read(NATIVE_METADATA)
                        params = native_override(native)
                        result["native"] = native
                        result["attached"] = override_on_attach(browser, params)
                        browser.call(
                            "Target.setAutoAttach",
                            {
                                "autoAttach": True,
                                "waitForDebuggerOnStart": True,
                                "flatten": True,
                                "filter": [{"type": t} for t in WORKER_TYPES],
                            },
                        )
                        browser.call(
                            "Target.createTarget",
                            {
                                "url": url,
                                "newWindow": True,
                                "width": 1440,
                                "height": 900,
                            },
                        )
                        browser.call("Target.closeTarget", {"targetId": probe.target})
                    elif mode == "create-url":
                        tab = Tab(browser, url)
                    else:
                        tab = Tab(browser)
                        if mode == "ua-override":
                            full = version["product"].split("/", 1)[1]
                            agent = version["userAgent"].replace(
                                "HeadlessChrome", "Chrome"
                            )
                            tab.call(
                                "Emulation.setUserAgentOverride",
                                override_params(agent, chrome_brand_list(), full),
                            )
                            result["override"] = agent
                        tab.navigate(url)
                    result["report"] = site.wait_for(f"{run}-identity", 40)
                finally:
                    browser.close()
            requests = site.requests_for(run)
            document = next(
                (r for r in requests if r["path"].startswith("/identity.html")), None
            )
            hints = next((r for r in requests if r["path"].startswith("/hints")), None)
            if result.get("report") is not None:
                result["report"]["documentHints"] = (
                    client_hints(document["headers"]) if document else None
                )
                result["report"]["requestHints"] = (
                    client_hints(hints["headers"]) if hints else None
                )
            result["documentHeaders"] = document["headers"] if document else None
            result["hintsHeaders"] = hints["headers"] if hints else None
            return result
    finally:
        shutil.rmtree(profile, ignore_errors=True)


def summarise(result: Mapping[str, Any]) -> dict[str, Any]:
    report = result.get("report") or {}
    return {
        "mode": result.get("mode"),
        "userAgent": report.get("userAgent"),
        "brands": [b.get("brand") for b in report.get("brands") or []],
        "webdriver": report.get("webdriver"),
        "historyLength": report.get("historyLength"),
        "activation": report.get("activation"),
        "headless": headless_traces(report),
        "workerMismatch": worker_mismatches(report),
        "plugins": len(report.get("plugins") or []),
        "notification": report.get("notification"),
        "webglRenderer": (report.get("webgl") or {}).get("unmaskedRenderer")
        if isinstance(report.get("webgl"), Mapping)
        else report.get("webgl"),
        "screen": report.get("screen"),
        "dpr": (report.get("window") or {}).get("dpr"),
    }


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.real_chrome.identity")
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--label", required=True)
    parser.add_argument("--switches", default="--headless")
    parser.add_argument("--env", action="append", nargs=2, default=[])
    parser.add_argument("--mode", action="append", choices=OPENINGS)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    arguments.work.mkdir(parents=True, exist_ok=True)
    arguments.out.mkdir(parents=True, exist_ok=True)
    environment = dict(arguments.env)
    for mode in arguments.mode or OPENINGS:
        run = f"{arguments.label}-{mode}-{int(time.time())}"
        try:
            result = opening(
                arguments.binary,
                shlex.split(arguments.switches),
                environment,
                mode,
                run,
                arguments.work.resolve(),
            )
        except (ProtocolError, TimeoutError) as error:
            result = {"mode": mode, "error": str(error)}
        result["label"] = arguments.label
        result["environment"] = environment
        path = arguments.out / f"{arguments.label}-{mode}.json"
        path.write_text(json.dumps(result, indent=1) + "\n")
        print(json.dumps({"label": arguments.label, **summarise(result)}), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
