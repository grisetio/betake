#!/usr/bin/env python3
# PROTOTYPE (ticket #4, final validated run). STAGE 2 only: offline
# classification over captured evidence. No browser, no network, no target
# visits. Reads the stage-1 evidence manifest plus the raw evidence files
# under runtime/validated-final/<run_id>/attempts/ and writes the sanitized
# final results.json (detector names, booleans, counts, marker classes only;
# never page text).
#
# v2-renderfix (this version): screenshot usability no longer gates on
# grayscale Shannon entropy. The classifier computes robust render metrics
# offline from the saved PNG (PIL only): occupied-pixel fraction outside the
# dominant background band, edge density, and the bounding box of
# non-background pixels. Sparse text on white now measures as visibly
# rendered. v1-initial required entropy >= 2.0 bits/pixel and mislabeled
# white-background pages with strong target-specific DOM evidence
# (Camoufox G2 1.888 bits with 141 product links, Camoufox Indeed 1.642
# bits with 16 job beacons, Camoufox scrapingcourse bypass page 0.58 bits)
# as unusable_shell.
#
# The detector registry below is frozen AFTER inspecting representative
# runtime screenshots and text for every engine-target pair, plus the
# parent's visual cross-check of every engine-target pair recorded in
# results.json (audit.visual_cross_check). If visual evidence shows usable
# target content that a detector misses, the detector is fixed here against
# the saved evidence and classification is rerun offline; the browser is
# never revisited.
#
# PROTOTYPE QUALITY, not production. The parent and user own the verdict.

import argparse
import json
import re
import sys
from pathlib import Path

# bump after detector fixes; recorded in results.json
DETECTOR_VERSION = "v2-renderfix"

# Render metric thresholds (see render_metrics below). A page counts as
# visibly rendered when at least 0.2% of pixels fall outside the dominant
# 16-step grayscale band AND at least 0.4% of pixels are edge pixels AND
# the non-background content spans at least 2% of both axes. Measured on
# this run: every page the parent saw as rendered has fg >= 0.0043 and
# edge >= 0.0096; a blank page is fg ~ 0, edge ~ 0. The entropy recorded by
# stage 1 is kept as a diagnostic observable but is NOT a gate.
FG_FRACTION_MIN = 0.002
EDGE_DENSITY_MIN = 0.004
BBOX_SPAN_MIN = 0.02

# Offline text detectors over the saved bounded rendered text.
# kind "count": number of case-insensitive substring occurrences.
# kind "regex": number of regex matches.
# Only "strong" detectors can establish usable content by themselves.
TEXT_DETECTORS = {
    "scrapingcourse_cloudflare": {
        # Success on this target is the explicit challenge-bypass page
        # ("You bypassed the Cloudflare challenge! :D"). A bare "cloudflare"
        # match also fires on the Firefox challenge page footer
        # ("Performance and Security by Cloudflare"), which v1-initial
        # misread as content; the success phrase is the strong signal.
        "t_bypass_phrase": {"kind": "count", "needle":
                            "bypassed the cloudflare challenge",
                            "strong": True},
    },
    "zillow_search": {
        "t_price_listings": {"kind": "regex",
                             "needle": r"\$\s?\d{1,3}(?:,\d{3})+",
                             "strong": True},
        "t_zestimate": {"kind": "count", "needle": "zestimate",
                        "strong": True},
    },
    "g2_category": {
        "t_project_management": {"kind": "count",
                                 "needle": "project management",
                                 "strong": True},
        "t_review_pill": {"kind": "count", "needle": "out of 5",
                          "strong": True},
    },
    "indeed_search": {
        "t_posted_ago": {"kind": "regex", "needle": r"\b\d+\+? days? ago\b",
                         "strong": True},
        "t_easily_apply": {"kind": "count", "needle": "easily apply",
                           "strong": True},
    },
    "footlocker_search": {
        "t_price_listings": {"kind": "regex",
                             "needle": r"\$\d+\.\d{2}", "strong": True},
        "t_running_shoes": {"kind": "count", "needle": "running shoes",
                            "strong": True},
        "t_quick_view": {"kind": "count", "needle": "quick view",
                         "strong": True},
    },
}

# Offline challenge/interstitial text markers. These never establish usable
# content; they only attribute a failure page when HTTP status and stage-1
# DOM markers do not (e.g. a 200 response serving a challenge interstitial).
CHALLENGE_PHRASES = [
    "just a moment",
    "verify you are human",
    "press & hold",
    "security verification",
    "additional verification required",
    "access to this page has been denied",
    "access is temporarily restricted",
]
GEOBLOCK_PHRASES = [
    "choose your country",
]

VERDICT_DEFS = {
    "Supported": "all 3 attempts rendered usable target content "
                 "(target-specific semantic signals + nonblank screenshot) "
                 "with no challenge/interstitial",
    "Conditional": "exactly 2 of 3 attempts rendered usable target content",
    "Unsupported": "at most 1 usable attempt and at least 2 "
                   "challenge/interstitial attempts: repeatedly blocked",
    "Inconclusive": "evidence could not attribute the result (single usable "
                    "attempt, or no usable attempts without repeated "
                    "challenges, e.g. timeouts, shells, 200-no-signal)",
}

VERDICT_RANK = {"Supported": 3, "Conditional": 2, "Inconclusive": 1,
                "Unsupported": 0}


def render_metrics(png_path: Path):
    """Compute robust visible-render metrics offline from the saved PNG.

    Returns (nonblank, dict) where dict carries the raw fractions for the
    audit trail. Bounded compute: image is downscaled to <=1280 px wide
    before scanning. Grayscale only; dominant 16-step band is the assumed
    background (handles white pages and, in principle, any solid tint).
    """
    from PIL import Image, ImageFilter  # imported here: stage-2 only dep
    im = Image.open(png_path).convert("L")
    if im.width > 1280:
        im = im.resize((1280, round(im.height * 1280 / im.width)))
    w, h = im.size
    n = w * h
    px = im.tobytes()
    hist = [0] * 16
    for v in px:
        hist[v >> 4] += 1
    dom = max(range(16), key=lambda i: hist[i])
    lo, hi = dom * 16, dom * 16 + 15
    fg = sum(1 for v in px if not (lo <= v <= hi)) / n
    edges = im.filter(ImageFilter.FIND_EDGES).tobytes()
    edge = sum(1 for v in edges if v > 24) / n
    minx, miny, maxx, maxy = w, h, -1, -1
    for i, v in enumerate(px):
        if not (lo <= v <= hi):
            x, y = i % w, i // w
            if x < minx:
                minx = x
            if x > maxx:
                maxx = x
            if y < miny:
                miny = y
            if y > maxy:
                maxy = y
    if maxx >= 0:
        bw = (maxx - minx + 1) / w
        bh = (maxy - miny + 1) / h
    else:
        bw = bh = 0.0
    nonblank = (fg >= FG_FRACTION_MIN and edge >= EDGE_DENSITY_MIN
                and bw >= BBOX_SPAN_MIN and bh >= BBOX_SPAN_MIN)
    m = {"fg_fraction": round(fg, 4), "edge_density": round(edge, 4),
         "bbox_w": round(bw, 2), "bbox_h": round(bh, 2),
         "nonblank": nonblank, "method": "v2-pixel-band-edge"}
    return nonblank, m


def run_text_detectors(case: str, text: str):
    """Return {detector_name: count} for the offline text registry."""
    out = {}
    low = (text or "").lower()
    for name, spec in TEXT_DETECTORS.get(case, {}).items():
        if spec["kind"] == "count":
            out[name] = low.count(spec["needle"])
        else:
            out[name] = len(re.findall(spec["needle"], text or "",
                                       re.IGNORECASE))
    return out


def offline_text_markers(text: str):
    low = (text or "").lower()
    return {
        "challenge": [p for p in CHALLENGE_PHRASES if p in low],
        "geoblock": [p for p in GEOBLOCK_PHRASES if p in low],
    }


def classify_attempt(att, evdir: Path, case: str):
    """Decide one attempt's status from stored observables + saved raw
    evidence. Returns (status, content_signal_names, audit, text_counts,
    render)."""
    harness_status = att.get("status", "captured")
    if harness_status != "captured":
        return (harness_status, [], {"source": "harness_exception",
                                     "detail": harness_status},
                run_text_detectors(case, ""), None)

    stem = f"{case}-{att['engine']}-a{att['attempt']}"
    text = ""
    tpath = evdir / f"{stem}.txt"
    if tpath.exists():
        text = tpath.read_text(encoding="utf-8", errors="replace")
    title = ""
    if text.startswith("title: "):
        head, _, rest = text.partition("\n\n")
        title = head[7:]
        text = rest
    text_counts = run_text_detectors(case, text)
    text_markers = offline_text_markers(text)

    dom = att.get("dom_detector_counts", {})
    dom_positive = [f"dom:{k}={v}" for k, v in dom.items() if v and v > 0]
    text_positive = [f"text:{k}={v}" for k, v in text_counts.items()
                     if v and v > 0]
    shot = att.get("screenshot")
    png = evdir / f"{stem}.png"
    if png.exists():
        nonblank, render = render_metrics(png)
        render_desc = (f"fg={render['fg_fraction']} "
                       f"edge={render['edge_density']} "
                       f"bbox={render['bbox_w']}x{render['bbox_h']} "
                       f"nonblank={nonblank}")
    else:
        nonblank, render = False, None
        render_desc = "png-missing"

    audit = {
        "dom_signals": dom_positive,
        "text_signals": text_positive,
        "screenshot": (f"entropy={shot.get('entropy_bits')} "
                       f"(stage-1 diagnostic, not a gate); {render_desc}"
                       if shot else render_desc),
        "offline_text_markers": {k: v for k, v in text_markers.items()
                                 if v},
        "http_status": att.get("http_status"),
        "markers": att.get("markers", {}),
        "title": title,  # offline audit only; never written to results
    }
    content = dom_positive or text_positive
    if content and nonblank:
        status = "usable"
    elif content and not nonblank:
        status = "unusable_shell"
    elif (att.get("http_status") or 0) >= 400 or att["markers"].get(
            "challenge") or text_markers["challenge"]:
        status = "challenge"
    elif att["markers"].get("geoblock") or text_markers["geoblock"]:
        status = "geoblock"
    elif att["markers"].get("consent"):
        status = "consent"
    elif att["markers"].get("error"):
        status = "generic_error"
    else:
        status = "no_positive_signal"
    return status, content + ([f"render:{render_desc}"] if status
                              == "usable" else []), audit, text_counts, render


def verdict_for(attempts):
    """Map 3 attempt classifications to a support level (accepted defs)."""
    passes = sum(1 for a in attempts if a["status"] == "usable")
    blocked = sum(1 for a in attempts if a["status"] in
                  ("challenge", "consent", "geoblock"))
    if passes == 3:
        return "Supported"
    if passes == 2:
        return "Conditional"
    if passes <= 1 and blocked >= 2:
        return "Unsupported"
    return "Inconclusive"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--runtime", required=True)
    ap.add_argument("--manifest", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    runtime = Path(args.runtime).resolve()
    manifest = json.loads(Path(args.manifest).read_text())
    run_id = manifest["run_id"]
    evdir = runtime / run_id / "attempts"

    out_attempts = []
    by_pair = {}
    for att in manifest["attempts"]:
        status, signals, audit, text_counts, render = classify_attempt(
            att, evdir, att["case"])
        rec = {
            "seq": att["seq"], "engine": att["engine"], "case": att["case"],
            "host": att["host"], "attempt": att["attempt"], "ts": att["ts"],
            "elapsed_ms": att.get("elapsed_ms"),
            "http_status": att.get("http_status"),
            "final_host": att.get("final_host"),
            "navigator_webdriver": att.get("navigator_webdriver"),
            "link_count": att.get("link_count"),
            "form_count": att.get("form_count"),
            "input_count": att.get("input_count"),
            "text_bytes": att.get("text_bytes"),
            "aria_bytes": att.get("aria_bytes"),
            "screenshot": att.get("screenshot"),
            "render_metrics": render,
            "dom_detector_counts": att.get("dom_detector_counts", {}),
            "offline_text_detector_counts": text_counts,
            "markers": att.get("markers", {}),
            "status": status,
            "verdict_signals": signals,
        }
        out_attempts.append(rec)
        by_pair.setdefault((att["engine"], att["case"]), []).append(rec)

    per_target = []
    for t in manifest["targets"]:
        catt = by_pair.get(("camoufox", t["case"]), [])
        fatt = by_pair.get(("firefox", t["case"]), [])
        cver = verdict_for(catt)
        fver = verdict_for(fatt)
        cr, fr = VERDICT_RANK[cver], VERDICT_RANK[fver]
        per_target.append({
            "case": t["case"], "host": t["host"],
            "camoufox": {"verdict": cver,
                         "statuses": [a["status"] for a in catt],
                         "usable_attempts": sum(1 for a in catt
                                                if a["status"] == "usable"),
                         "verdict_signals": [a["verdict_signals"]
                                             for a in catt]},
            "firefox": {"verdict": fver,
                        "statuses": [a["status"] for a in fatt],
                        "usable_attempts": sum(1 for a in fatt
                                               if a["status"] == "usable"),
                         "verdict_signals": [a["verdict_signals"]
                                             for a in fatt]},
            "comparison": "same" if cr == fr else
                          ("camoufox_better" if cr > fr
                           else "firefox_better"),
        })

    def agg(rows):
        d = {"attempts": len(rows), "usable": 0, "challenge": 0,
             "consent": 0, "geoblock": 0, "generic_error": 0,
             "unusable_shell": 0, "timeout": 0, "error": 0,
             "no_positive_signal": 0, "webdriver_true": 0,
             "webdriver_false": 0, "webdriver_unobserved": 0}
        for a in rows:
            s = a["status"]
            key = ("error" if s.startswith("error:") else s)
            d[key] = d.get(key, 0) + 1
            wd = a.get("navigator_webdriver")
            if wd is True:
                d["webdriver_true"] += 1
            elif wd is False:
                d["webdriver_false"] += 1
            else:
                d["webdriver_unobserved"] += 1
        return d

    attempts_sanitized = out_attempts

    doc = {
        "generated_at": manifest["generated_at"],
        "run_id": run_id,
        "kind": "engine_finalists_validated_v1_results",
        "question": manifest["question"],
        "pins": manifest["pins"],
        "design": manifest["design"],
        "targets": manifest["targets"],
        "schedule": manifest["schedule"],
        "attempts": attempts_sanitized,
        "per_target": per_target,
        "verdict_summary": {t["case"]: {"camoufox": t["camoufox"]["verdict"],
                                        "firefox": t["firefox"]["verdict"],
                                        "comparison": t["comparison"]}
                            for t in per_target},
        "aggregates": {
            "by_engine": {e: agg([a for a in out_attempts
                                  if a["engine"] == e])
                          for e in ("camoufox", "firefox")},
        },
        "audit": {
            "classifier_version": DETECTOR_VERSION,
            "change": (
                "Screenshot usability no longer gates on grayscale Shannon "
                "entropy. The classifier now computes render metrics "
                "offline from each saved PNG (PIL, grayscale, downscaled to "
                "<=1280 px): occupied-pixel fraction outside the dominant "
                "16-step grayscale band (fg_fraction), edge density (PIL "
                "FIND_EDGES > 24), and the bounding box of non-background "
                "pixels. nonblank = fg >= 0.002 AND edge >= 0.004 AND bbox "
                ">= 0.02 x 0.02. Sparse text on white now measures as "
                "visibly rendered. The stage-1 entropy observable is "
                "retained as a diagnostic but is not a gate. Thresholds "
                "chosen against this run: every page the parent saw as "
                "rendered has fg >= 0.0043 and edge >= 0.0096; a blank "
                "page is fg ~ 0, edge ~ 0."),
            "why": (
                "v1-initial required entropy >= 2.0 bits/pixel for "
                "nonblank. White-background pages with strong "
                "target-specific DOM evidence measured below that and were "
                "misclassified unusable_shell: Camoufox G2 (1.888-1.896 "
                "bits, 141 product links and 15 cards per attempt), "
                "Camoufox Indeed (1.641-1.642 bits, 16 job beacons and 66 "
                "data-jk links per attempt), Camoufox scrapingcourse "
                "challenge-bypass page (0.511-0.584 bits, 'You bypassed "
                "the Cloudflare challenge! :D'), and Firefox Indeed "
                "attempt 1 (1.884 bits, 16 job beacons). The v1 bare "
                "'cloudflare' text needle also misread the Firefox "
                "challenge-page footer ('Performance and Security by "
                "Cloudflare') as content; v2 matches the success phrase "
                "'bypassed the Cloudflare challenge' instead."),
            "visual_cross_check": (
                "Parent visual inspection of representative screenshots "
                "for every engine-target pair agrees with the v2 statuses: "
                "(1) scrapingcourse: Camoufox attempts render the explicit "
                "successful challenge-bypass page (usable); Firefox "
                "renders the interactive security-verification challenge "
                "or times out (challenge/timeout). (2) G2: Camoufox "
                "renders the full project-management listing with product "
                "cards (usable, matching the DOM counts); Firefox renders "
                "'Access is temporarily restricted.' (challenge). (3) "
                "Indeed: Camoufox renders actual software-engineer job "
                "results (usable); Firefox attempt 1 renders results "
                "(usable) while later attempts challenge or time out. (4) "
                "Zillow: attempt 1 renders the search application for both "
                "engines (usable); later attempts challenge. (5) "
                "Footlocker: both engines render only a country chooser, "
                "not the requested product-search workflow (geoblock). "
                "v2 offline classification matches all of these "
                "observations; no page was reclassified against visual "
                "evidence."),
            "scope": (
                "Offline reclassification only over run "
                f"{run_id}: no target was revisited, no stage-1 "
                "observable was changed, and all 30 attempts are "
                "preserved. The superseded v1-initial statuses are not "
                "retained in this file."),
        },
        "verdict_definitions": VERDICT_DEFS,
        "detector_registry": {
            "version": DETECTOR_VERSION,
            "render_metric": {
                "method": "v2-pixel-band-edge",
                "fg_fraction_min": FG_FRACTION_MIN,
                "edge_density_min": EDGE_DENSITY_MIN,
                "bbox_span_min": BBOX_SPAN_MIN,
                "note": "entropy is a stage-1 diagnostic only, not a gate",
            },
            "dom_detectors": {t["case"]: t["dom_detector_names"]
                              for t in manifest["targets"]},
            "offline_text_detectors": {
                c: list(d.keys()) for c, d in TEXT_DETECTORS.items()},
            "offline_text_markers": {
                "challenge": CHALLENGE_PHRASES,
                "geoblock": GEOBLOCK_PHRASES,
            },
        },
        "limitations": [
            "Fixed engine order requested for this run: ALL Camoufox blocks "
            "ran first, then ALL Firefox blocks. This order cannot separate "
            "engine capability from engine position and cannot prove or "
            "rule out IP-reputation contamination in either direction. One "
            "IP, one machine.",
            "Usable = target-specific semantic signals AND a visibly "
            "rendered screenshot (v2 pixel render metric, not entropy). "
            "HTTP 200 alone, large text alone, or a generic home page is "
            "insufficient. A diagnostic page load is not a workflow pass.",
            "Firefox navigator.webdriver=true is a measured page-visible "
            "automation marker when observed; unobserved on timeout/error "
            "attempts is recorded as unobserved, not assumed.",
            "Camoufox fingerprint persistence is a separate question and "
            "remains Inconclusive; this run did not probe identity.",
            "Superseded provisional scores from earlier ticket-#4 runs are "
            "not reused here; this result set stands alone.",
            "Raw evidence (screenshots, bounded text, aria snapshots, "
            "profiles, logs) lives under runtime/validated-final/ and is "
            "disposable; it must not enter Git. The final result set holds "
            "detector names, booleans, counts, and marker classes only.",
        ],
    }

    tmp = Path(args.out).with_suffix(".tmp")
    tmp.write_text(json.dumps(doc, indent=2))
    tmp.replace(args.out)
    print(f"classified {len(out_attempts)} attempts "
          f"(detector {DETECTOR_VERSION}) -> {args.out}", flush=True)
    for t in per_target:
        print(f"  {t['case']}: camoufox={t['camoufox']['verdict']} "
              f"({','.join(t['camoufox']['statuses'])}) | "
              f"firefox={t['firefox']['verdict']} "
              f"({','.join(t['firefox']['statuses'])}) -> "
              f"{t['comparison']}", flush=True)


if __name__ == "__main__":
    main()
