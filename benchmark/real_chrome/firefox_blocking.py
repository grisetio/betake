from __future__ import annotations

import argparse
import asyncio
import importlib
import json
import shutil
import sys
import tempfile
import time
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from benchmark.real_chrome.extensions import (
    blocking_url,
    fixture_hosts,
    score,
    server_hits,
)
from benchmark.real_chrome.site import PAGE_HOST, FixtureSite

TERMS_OF_USE = {"termsofuse.bypassNotification": True}


def routing_prefs(hosts: Sequence[str]) -> dict[str, object]:
    return {
        "network.dns.localDomains": ",".join(hosts),
        "network.proxy.no_proxies_on": ",".join(hosts),
    }


async def attempt(
    app: Path,
    work: Path,
    xpis: Sequence[Path],
    settle: float,
    label: str,
    page_host: str = PAGE_HOST,
) -> dict[str, Any]:
    honest = importlib.import_module("honest")
    root = Path(tempfile.mkdtemp(prefix="ffblock-", dir=work))
    socket = honest.DriverSocket()
    firefox = None
    result: dict[str, Any] = {"label": label, "xpis": [p.name for p in xpis]}
    try:
        with FixtureSite(accept_ch=False) as site:
            port = await socket.start()
            profile = honest.create_profile(
                root / "profile",
                driver_port=port,
                downloads=root / "downloads",
                extra_prefs={
                    **honest.HEADLESS_INPUT_PREFS,
                    **TERMS_OF_USE,
                    **routing_prefs(fixture_hosts()),
                },
                extra_xpis=list(xpis),
            )
            result["addons"] = sorted(
                p.name for p in (profile / "extensions").glob("*.xpi")
            )
            firefox = honest.Firefox(app=app, profile=profile, headless=True)
            firefox.launch()
            await asyncio.wait_for(socket.connected.wait(), 60)
            opened = await socket.call("open", width=1440, height=900)
            await asyncio.sleep(settle)
            run = f"{label}-{int(time.time())}"
            await socket.call(
                "navigate",
                tabId=opened["tabId"],
                url=blocking_url(site, run, page_host),
                settle=False,
            )
            report = await asyncio.to_thread(site.wait_for, f"{run}-blocking", 30)
            result["report"] = report
            result["score"] = score(report)
            result["hits"] = server_hits(site.third_party())
    finally:
        if firefox is not None:
            firefox.stop()
        await socket.stop()
        shutil.rmtree(root, ignore_errors=True)
    return result


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="python -m benchmark.real_chrome.firefox_blocking"
    )
    parser.add_argument("--e6", type=Path, required=True)
    parser.add_argument("--firefox-app", type=Path, required=True)
    parser.add_argument("--xpi", action="append", type=Path, default=[])
    parser.add_argument("--label", required=True)
    parser.add_argument("--settle", type=float, default=15.0)
    parser.add_argument("--page-host", default=PAGE_HOST)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    arguments.work.mkdir(parents=True, exist_ok=True)
    arguments.out.mkdir(parents=True, exist_ok=True)
    e6 = arguments.e6.resolve()
    sys.path.insert(0, str(e6 / "prototypes" / "honest-firefox"))
    result = asyncio.run(
        attempt(
            arguments.firefox_app.resolve(),
            arguments.work.resolve(),
            [p.resolve() for p in arguments.xpi],
            arguments.settle,
            arguments.label,
            arguments.page_host,
        )
    )
    (arguments.out / f"{arguments.label}.json").write_text(
        json.dumps(result, indent=1) + "\n"
    )
    print(
        json.dumps({"label": arguments.label, "score": result.get("score")}), flush=True
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
