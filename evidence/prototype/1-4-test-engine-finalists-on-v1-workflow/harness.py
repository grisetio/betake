#!/usr/bin/env python3
# PROTOTYPE (ticket #4, final validated run): evidence-rich engine finalist
# comparison. STAGE 1 only: execute attempts and save raw runtime evidence.
# Classification happens offline in classify.py after representative evidence
# inspection; the harness never decides a verdict.
#
# Question: across the same five hard read-only workflows, which engine
# actually renders usable target content, and which shows a challenge,
# interstitial, timeout, or unusable shell?
#
# Design (fixed by the ticket):
# - ALL Camoufox first: five target blocks (fresh isolated profile per
#   engine per target, 3 paced attempts each, full close + leftover scan
#   after every block). Then vanilla Playwright Firefox runs the same five
#   blocks. 30 attempts total, one run ID.
# - Per attempt: navigate (bounded), then poll for usable semantic content
#   OR a challenge/interstitial marker (not just domcontentloaded), then
#   capture sanitized observables + raw evidence (screenshot, bounded
#   rendered text, bounded aria snapshot) under runtime/validated-final/.
# - Raw evidence is disposable and never enters Git. results.json (written
#   by classify.py) holds detector names, booleans, and counts only.
# - navigator.webdriver is recorded whenever page evaluation succeeds.
# - Anonymous: no cookie import, no authentication, no forms, no downloads.
#
# PROTOTYPE QUALITY, not production. The parent and user own the verdict.

import argparse
import json
import math
import os
import signal
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from urllib.parse import urlparse

NAV_TIMEOUT_MS = 8000          # navigation cap per attempt
PACE_S = 2                     # minimum interval between attempt starts
ATTEMPTS_PER_ENGINE = 3
SETTLE_S = 6                   # bounded poll for content or challenge
POLL_S = 0.5
BUDGET_S = 570                 # hard wall-clock budget, whole run < 10 min
TEXT_LIMIT = 6000              # bounded rendered text saved per attempt
ARIA_LIMIT = 30000             # bounded aria snapshot saved per attempt
MARK_TEXT_CHARS = 3000         # marker scan window

PIN_NOTE = ("camoufox==0.5.5 on browser 152.0.4-beta.29; playwright==1.60.0 "
            "with its firefox-1522 build (Firefox 150.0.2); Python 3.12 via "
            "uv run --no-project; pillow for screenshot entropy")

# Selector-union DOM detectors per target. Selector strings are built into
# one JS expression each; counts (never page text) are recorded.
TARGETS = [
    {
        "case": "scrapingcourse_cloudflare",
        "host": "www.scrapingcourse.com",
        "url": "https://www.scrapingcourse.com/cloudflare-challenge",
        "note": "public scrape-practice page behind a live challenge "
                "(hypothesis, unverified)",
        "dom_detectors": {
            "h_cloudflare": "h1,h2",           # + text filter below
            "jsonld_anytype": "script[type='application/ld+json']",
        },
    },
    {
        "case": "zillow_search",
        "host": "www.zillow.com",
        "url": "https://www.zillow.com/homes/for_sale/",
        "note": "for-sale search listing workflow (hypothesis, unverified)",
        "dom_detectors": {
            "property_card_testid": (
                "[data-test*='property-card'],[data-testid*='property-card'],"
                "[class*='property-card'],[class*='PropertyCard']"),
            "homedetails_links": "a[href*='/homedetails/']",
            "tiled_listings": "ul[class*='list-card'],[class*='photo-cards']",
        },
    },
    {
        "case": "g2_category",
        "host": "www.g2.com",
        "url": "https://www.g2.com/categories/project-management",
        "note": "category listing workflow (hypothesis, unverified)",
        "dom_detectors": {
            "product_links": "a[href*='/products/']",
            "product_cards": (
                "[data-product-id],div[class*='product-card'],"
                "[class*='product-listing']"),
            "jsonld_product": "script[type='application/ld+json']",
        },
    },
    {
        "case": "indeed_search",
        "host": "www.indeed.com",
        "url": "https://www.indeed.com/jobs?q=software+engineer",
        "note": "job search results workflow (hypothesis, unverified)",
        "dom_detectors": {
            "job_seen_beacon": ".job_seen_beacon",
            "data_jk_links": "[data-jk],a[href*='jk='],a[href*='/viewjob']",
            "jsonld_jobposting": "script[type='application/ld+json']",
        },
    },
    {
        "case": "footlocker_search",
        "host": "www.footlocker.com",
        "url": "https://www.footlocker.com/search?query=running%20shoes",
        "note": "product search results workflow (hypothesis, unverified)",
        "dom_detectors": {
            "product_card_classes": (
                "div.ProductCard,[class*='ProductCard'],"
                "[class*='product-card'],li[class*='product-grid']"),
            "product_links": "a[href*='/product/']",
            "jsonld_product": "script[type='application/ld+json']",
        },
    },
]

# Text filters applied to specific selectors (detector name -> (selector,
# lowercase substring)). Used where a bare selector count is too weak.
TEXT_FILTERED = {
    "h_cloudflare": ("h1,h2", "cloudflare"),
    "jsonld_anytype": ("script[type='application/ld+json']", '"@type"'),
    "jsonld_product": ("script[type='application/ld+json']", "Product"),
    "jsonld_jobposting": ("script[type='application/ld+json']", "JobPosting"),
}

# Sanitized text marker classes, scanned against a bounded lowercase
# innerText window. Classes only are recorded; the matched text is not.
CHALLENGE_MARKERS = (
    "just a moment", "checking your browser", "verify you are human",
    "verify you are a human", "are you a robot", "attention required",
    "checking if the site connection is secure",
    "enable javascript and cookies to continue", "unusual traffic",
    "access denied", "captcha", "px-captcha", "datadome", "perimeterx",
    "akamai", "cf_chl_", "one more step", "protection page",
)
CONSENT_MARKERS = (
    "before you continue", "we value your privacy", "manage cookies",
    "cookie preferences", "privacy settings", "accept all cookies",
    "consent preferences",
)
GEOBLOCK_MARKERS = (
    "not available in your region", "not available in your country",
    "unavailable in your region", "geo-block", "geoblock",
    "you do not have permission to access this page",
    "access to this page has been denied",
)
ERROR_MARKERS = (
    "page not found", "404 not found", "error 404", "server error",
    "503 service unavailable", "service unavailable",
    "something went wrong", "this page isn't working",
)


def now_iso() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def scan_markers(page):
    """Return (challenge, consent, geoblock, error) marker class lists.
    Matches against a bounded innerText; the text itself is never stored."""
    try:
        txt = (page.evaluate(
            "() => (document.body && document.body.innerText) || ''"
        ) or "").lower()[:MARK_TEXT_CHARS]
    except Exception:
        return [], [], [], []
    chal = [f"text:{m}" for m in CHALLENGE_MARKERS if m in txt]
    cons = [f"consent:{m}" for m in CONSENT_MARKERS if m in txt]
    geo = [f"geo:{m}" for m in GEOBLOCK_MARKERS if m in txt]
    err = [f"error:{m}" for m in ERROR_MARKERS if m in txt]
    return chal, cons, geo, err


def eval_dom_detectors(page, tgt):
    """Run selector-union detectors. TEXT_FILTERED selectors additionally
    require a lowercase substring in the element's text content."""
    counts = {}
    for name, sel in tgt["dom_detectors"].items():
        try:
            if name in TEXT_FILTERED:
                sel_f, needle = TEXT_FILTERED[name]
                if sel_f != sel:
                    counts[name] = 0
                    continue
                counts[name] = int(page.evaluate(
                    "() => [...document.querySelectorAll(%r)]"
                    ".filter(e => ((e.textContent||e.innerText||'')"
                    ".toLowerCase()).includes(%r)).length" % (sel, needle)))
            else:
                counts[name] = int(page.evaluate(
                    "() => document.querySelectorAll(%r).length" % sel))
        except Exception:
            counts[name] = 0
    return counts


def png_meta(path: Path):
    """Dimensions + Shannon entropy (bits) of a PNG screenshot."""
    from PIL import Image
    img = Image.open(path).convert("L")
    w, h = img.size
    hist = img.histogram()
    n = sum(hist)
    ent = -sum((c / n) * math.log2(c / n) for c in hist if c) if n else 0.0
    return w, h, round(ent, 3)


def host_of(url: str) -> str:
    try:
        return urlparse(url).netloc or ""
    except Exception:
        return ""


def capture_raw(page, outdir: Path, stem: str):
    """Save screenshot, bounded rendered text, bounded aria snapshot.
    Returns evidence dict with byte counts and screenshot metadata."""
    ev = {"text_bytes": 0, "aria_bytes": 0, "screenshot": None}
    try:
        txt = page.evaluate("() => (document.body && document.body.innerText)"
                            " || ''") or ""
    except Exception:
        txt = ""
    try:
        title = page.title() or ""
    except Exception:
        title = ""
    body = f"title: {title}\nurl-host: {host_of(page.url)}\n\n{txt}"
    (outdir / f"{stem}.txt").write_text(body[:TEXT_LIMIT],
                                        encoding="utf-8")
    ev["text_bytes"] = min(len(body), TEXT_LIMIT)
    try:
        aria = page.locator("body").aria_snapshot() or ""
    except Exception:
        aria = ""
    (outdir / f"{stem}.aria.txt").write_text(aria[:ARIA_LIMIT],
                                             encoding="utf-8")
    ev["aria_bytes"] = min(len(aria), ARIA_LIMIT)
    png = outdir / f"{stem}.png"
    try:
        page.screenshot(path=str(png))
        w, h, ent = png_meta(png)
        ev["screenshot"] = {"width": w, "height": h, "entropy_bits": ent,
                            "nonblank": ent >= 2.0}
    except Exception:
        ev["screenshot"] = None
    return ev


def attempt_once(page, tgt, outdir: Path, stem: str):
    """One paced attempt: navigate, bounded settle polling, capture.
    Returns sanitized observables (no page text)."""
    resp = page.goto(tgt["url"], timeout=NAV_TIMEOUT_MS,
                     wait_until="domcontentloaded")
    rec = {"http_status": int(resp.status) if resp is not None else 0,
           "final_host": host_of(page.url)}

    # Bounded settle: poll for usable content or a challenge/interstitial.
    settle_end = time.monotonic() + SETTLE_S
    counts, markers = {}, {"challenge": [], "consent": [], "geoblock": [],
                           "error": []}
    while True:
        counts = eval_dom_detectors(page, tgt)
        chal, cons, geo, err = scan_markers(page)
        markers = {"challenge": chal, "consent": cons, "geoblock": geo,
                   "error": err}
        positive = any(v > 0 for v in counts.values())
        if positive:
            break
        if chal or cons or geo:
            # keep polling: a challenge may auto-resolve within the window
            if time.monotonic() >= settle_end:
                break
        elif time.monotonic() >= settle_end:
            break
        time.sleep(POLL_S)

    # Links / forms / inputs.
    try:
        rec["link_count"] = int(page.evaluate(
            "() => document.querySelectorAll('a[href]').length"))
    except Exception:
        rec["link_count"] = 0
    try:
        rec["form_count"] = int(page.evaluate(
            "() => document.querySelectorAll('form').length"))
    except Exception:
        rec["form_count"] = 0
    try:
        rec["input_count"] = int(page.evaluate(
            "() => document.querySelectorAll('input,textarea,select')"
            ".length"))
    except Exception:
        rec["input_count"] = 0

    ev = capture_raw(page, outdir, stem)
    rec.update(ev)
    rec["dom_detector_counts"] = counts
    rec["markers"] = markers
    try:
        rec["navigator_webdriver"] = bool(
            page.evaluate("() => navigator.webdriver"))
    except Exception:
        rec["navigator_webdriver"] = None
    return rec


def ensure_profile_closed(prof: Path):
    """Kill any leftover browser process holding this profile dir. Used to
    guarantee a block's engine is fully closed before the next block."""
    me = os.getpid()
    out = subprocess.run(["ps", "-axo", "pid=,command="],
                         capture_output=True, text=True).stdout
    for line in out.splitlines():
        pid, _, cmd = line.strip().partition(" ")
        if not pid.isdigit() or int(pid) == me:
            continue
        if str(prof) in cmd:
            try:
                os.kill(int(pid), signal.SIGKILL)
                print(f"    killed leftover pid {pid}", flush=True)
            except ProcessLookupError:
                pass
    time.sleep(0.3)


class Runner:
    """One engine, one fresh profile per target, 3 paced attempts."""

    def __init__(self, engine: str, runtime: Path, run_id: str):
        self.engine = engine
        self.runtime = runtime
        self.run_id = run_id

    def profile_dir(self, case: str) -> Path:
        return (self.runtime / "profiles" / self.run_id /
                f"{self.engine}-{case}")

    def run_block(self, tgt, evdir: Path, deadline: float):
        prof = self.profile_dir(tgt["case"])
        prof.parent.mkdir(parents=True, exist_ok=True)
        evdir.mkdir(parents=True, exist_ok=True)
        t0 = time.monotonic()
        if self.engine == "camoufox":
            from camoufox.sync_api import Camoufox
            cm = Camoufox(i_know_what_im_doing=True, persistent_context=True,
                          user_data_dir=str(prof), headless=False)
            ctx = cm.__enter__()
            try:
                page = ctx.pages[0] if ctx.pages else ctx.new_page()
                try:
                    page.set_viewport_size({"width": 1280, "height": 800})
                except Exception:
                    pass
                recs = self._attempts(page, tgt, evdir, t0, deadline)
            finally:
                try:
                    ctx.close()
                except Exception:
                    pass
                try:
                    cm.__exit__(None, None, None)
                except Exception:
                    pass
            ensure_profile_closed(prof)
        else:
            from playwright.sync_api import sync_playwright
            with sync_playwright() as pw:
                ctx = pw.firefox.launch_persistent_context(
                    str(prof), headless=False, timeout=NAV_TIMEOUT_MS)
                try:
                    page = ctx.pages[0] if ctx.pages else ctx.new_page()
                    try:
                        page.set_viewport_size(
                            {"width": 1280, "height": 800})
                    except Exception:
                        pass
                    recs = self._attempts(page, tgt, evdir, t0, deadline)
                finally:
                    try:
                        ctx.close()
                    except Exception:
                        pass
            ensure_profile_closed(prof)
        return recs

    def _attempts(self, page, tgt, evdir, t0, deadline):
        out = []
        last_start = None
        for i in range(1, ATTEMPTS_PER_ENGINE + 1):
            now = time.monotonic()
            planned = now if last_start is None else max(now,
                                                         last_start + PACE_S)
            if planned > deadline:
                out.append({"attempt": i, "ts": now_iso(),
                            "status": "error:budget_deadline",
                            "http_status": 0, "elapsed_ms":
                                int((time.monotonic() - t0) * 1000)})
                continue
            if planned > now:
                time.sleep(planned - now)
            last_start = time.monotonic()
            stem = f"{tgt['case']}-{self.engine}-a{i}"
            try:
                rec = attempt_once(page, tgt, evdir, stem)
                rec["status"] = "captured"   # real status decided offline
            except Exception as e:
                name = type(e).__name__
                status = "timeout" if "Timeout" in name else f"error:{name}"
                # capture whatever evidence exists even after a timeout
                ev = capture_raw(page, evdir, stem)
                rec = {"http_status": 0,
                       "final_host": host_of(page.url) if page else "",
                       "status": status, **ev, "dom_detector_counts": {},
                       "markers": {}, "navigator_webdriver": None,
                       "link_count": 0, "form_count": 0, "input_count": 0}
            rec["attempt"] = i
            rec["ts"] = now_iso()
            rec["elapsed_ms"] = int((time.monotonic() - t0) * 1000)
            out.append(rec)
        return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--runtime", required=True)
    ap.add_argument("--run-id", required=True)
    ap.add_argument("--out", required=True,
                    help="evidence manifest written under runtime/")
    args = ap.parse_args()
    runtime = Path(args.runtime).resolve()
    out_path = Path(args.out).resolve()
    out_path.parent.mkdir(parents=True, exist_ok=True)

    t_start = time.monotonic()
    deadline = t_start + BUDGET_S
    run_dir = runtime / args.run_id
    evdir = run_dir / "attempts"
    evdir.mkdir(parents=True, exist_ok=True)

    # Fixed order requested by the user: ALL Camoufox blocks first, then ALL
    # Firefox blocks. This order cannot separate engine capability from
    # engine-position effects; recorded as a limitation.
    schedule = []
    seq = 0
    for engine in ("camoufox", "firefox"):
        for t in TARGETS:
            seq += 1
            schedule.append({"seq": seq, "engine": engine,
                             "target": t["case"], "host": t["host"],
                             "position": engine})

    doc = {
        "generated_at": now_iso(),
        "run_id": args.run_id,
        "kind": "engine_finalists_validated_v1_stage1_evidence",
        "question": (
            "Across the same five hard read-only workflows, which engine "
            "renders usable target content, and which shows a challenge, "
            "interstitial, timeout, or unusable shell? Evidence: rendered "
            "text, aria snapshots, DOM signals, screenshots."),
        "pins": PIN_NOTE,
        "design": {
            "order": "ALL camoufox blocks first (5 targets x 3 attempts), "
                     "full close + leftover scan after each block, then ALL "
                     "firefox blocks. Fixed engine order: cannot separate "
                     "engine capability from engine position, and cannot "
                     "prove or rule out IP contamination.",
            "targets": len(TARGETS),
            "attempts_per_engine_per_target": ATTEMPTS_PER_ENGINE,
            "total_attempts": len(schedule) * ATTEMPTS_PER_ENGINE,
            "profiles": "fresh isolated profile per engine per target under "
                        "runtime/validated-final/profiles/<run_id>/; no "
                        "cookie import, no authentication (anonymous)",
            "nav_timeout_ms": NAV_TIMEOUT_MS,
            "settle_poll_s": SETTLE_S,
            "min_interval_between_attempts_s": PACE_S,
            "budget_s": BUDGET_S,
            "raw_evidence_dir": str(evdir),
        },
        "targets": [{"case": t["case"], "host": t["host"], "note": t["note"],
                     "dom_detector_names": list(t["dom_detectors"])}
                    for t in TARGETS],
        "schedule": schedule,
        "attempts": [],
        "limitations": [
            "ALL Camoufox blocks ran first, then ALL Firefox blocks: the "
            "fixed order cannot separate engine capability from engine "
            "position and cannot prove or rule out IP-reputation "
            "contamination. One IP, one machine.",
            "Raw evidence (screenshots, bounded text, aria snapshots) stays "
            "under runtime/validated-final/ and is disposable; the final "
            "results.json carries detector names, booleans, counts, and "
            "marker classes only.",
        ],
    }

    def flush():
        tmp = out_path.with_suffix(".tmp")
        tmp.write_text(json.dumps(doc, indent=2))
        tmp.replace(out_path)

    flush()

    for blk in schedule:
        tgt = next(t for t in TARGETS if t["case"] == blk["target"])
        eng = Runner(blk["engine"], runtime, args.run_id)
        print(f"[{blk['seq']:02d}/{len(schedule)}] {blk['engine']} "
              f"{tgt['case']} ({tgt['host']}) starting", flush=True)
        blk["started_ts"] = now_iso()
        blk["profile"] = str(eng.profile_dir(tgt["case"]).relative_to(
            runtime))
        try:
            attempts = eng.run_block(tgt, evdir, deadline)
        except Exception as e:
            name = type(e).__name__
            attempts = [{"attempt": i + 1, "ts": now_iso(),
                         "status": f"error:{name}", "http_status": 0}
                        for i in range(ATTEMPTS_PER_ENGINE)]
        for a in attempts:
            doc["attempts"].append({"run_id": args.run_id, "seq": blk["seq"],
                                    "engine": blk["engine"],
                                    "case": tgt["case"],
                                    "host": tgt["host"], **a})
            print(f"    -> attempt {a['attempt']}: {a.get('status','?')}"
                  + (f" http={a['http_status']}" if a.get("http_status")
                     else ""), flush=True)
        blk["finished_ts"] = now_iso()
        flush()

    doc["run_complete"] = True
    doc["wall_clock_s"] = int(time.monotonic() - t_start)
    flush()
    print(f"done: run_id={args.run_id} wall_clock_s={doc['wall_clock_s']}",
          flush=True)


if __name__ == "__main__":
    main()
