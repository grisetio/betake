#!/usr/bin/env python3
from __future__ import annotations

import argparse
import csv
import itertools
import json
import subprocess
import sys
import tempfile
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass
from datetime import date, timedelta
from pathlib import Path

import patchset

from live_web.firefox_releases import (
    ReleaseLine,
    UpstreamRelease,
    line_releases,
)
from live_web.security_advisories import Advisory, parse_advisory

LINES = (ReleaseLine.RAPID, ReleaseLine.ESR)


class ReportDataError(ValueError):
    pass


@dataclass(frozen=True)
class Window:
    start: date
    end: date

    def __post_init__(self) -> None:
        if self.end < self.start:
            raise ValueError("a window ends on or after its start")

    def __contains__(self, day: object) -> bool:
        return isinstance(day, date) and self.start <= day <= self.end

    @property
    def days(self) -> int:
        return (self.end - self.start).days + 1

    def each_day(self) -> Iterable[date]:
        for offset in range(self.days):
            yield self.start + timedelta(days=offset)


def all_releases(document: object, line: ReleaseLine) -> tuple[UpstreamRelease, ...]:
    return line_releases(document, line, since=date.min)


def tracked_releases(
    releases: Iterable[UpstreamRelease], line: ReleaseLine
) -> tuple[UpstreamRelease, ...]:
    ordered = sorted(
        releases, key=lambda release: (release.published_on, release.version)
    )
    if line is ReleaseLine.RAPID:
        return tuple(ordered)
    tracked: list[UpstreamRelease] = []
    branch = 0
    for release in ordered:
        branch = max(branch, release.version.major)
        if release.version.major == branch:
            tracked.append(release)
    return tuple(tracked)


def fixed_on(
    releases: Iterable[UpstreamRelease],
    advisories: Sequence[Advisory],
    line: ReleaseLine,
) -> tuple[UpstreamRelease, ...]:
    return tuple(
        release
        for release in releases
        if any(advisory.fixes(line, release.version) for advisory in advisories)
    )


@dataclass(frozen=True)
class LineCount:
    line: ReleaseLine
    releases: int
    majors: int
    security_releases: int
    alone_security_releases: int
    exploited_advisories: int

    def build_hours(self, minutes_per_build: float) -> float:
        return self.releases * minutes_per_build / 60


def line_counts(
    document: object, advisories: Sequence[Advisory], window: Window
) -> dict[ReleaseLine, LineCount]:
    tracked = {
        line: tracked_releases(all_releases(document, line), line) for line in LINES
    }
    security = {line: fixed_on(tracked[line], advisories, line) for line in LINES}
    security_days = {
        line: {release.published_on for release in security[line]} for line in LINES
    }
    counts: dict[ReleaseLine, LineCount] = {}
    for line in LINES:
        other = ReleaseLine.ESR if line is ReleaseLine.RAPID else ReleaseLine.RAPID
        inside = [
            release for release in tracked[line] if release.published_on in window
        ]
        secure = [
            release for release in security[line] if release.published_on in window
        ]
        exploited = {
            advisory.name
            for advisory in advisories
            if advisory.exploited
            for release in secure
            if advisory.fixes(line, release.version)
        }
        counts[line] = LineCount(
            line=line,
            releases=len(inside),
            majors=len({release.version.major for release in inside})
            if line is ReleaseLine.RAPID
            else len(
                {release.version.major for release in inside}
                - {
                    release.version.major
                    for release in tracked[line]
                    if release.published_on < window.start
                }
            ),
            security_releases=len(secure),
            alone_security_releases=sum(
                1
                for release in secure
                if release.published_on not in security_days[other]
            ),
            exploited_advisories=len(exploited),
        )
    return counts


def newest_major(releases: Sequence[UpstreamRelease], day: date) -> int | None:
    return max(
        (release.version.major for release in releases if release.published_on <= day),
        default=None,
    )


@dataclass(frozen=True)
class MajorGap:
    mean: float
    smallest: int
    largest: int


def esr_major_gap(document: object, window: Window) -> MajorGap:
    rapid = tracked_releases(
        all_releases(document, ReleaseLine.RAPID), ReleaseLine.RAPID
    )
    esr = tracked_releases(all_releases(document, ReleaseLine.ESR), ReleaseLine.ESR)
    gaps: list[int] = []
    for day in window.each_day():
        newest = newest_major(rapid, day)
        branch = newest_major(esr, day)
        if newest is None or branch is None:
            raise ReportDataError(f"no release on both lines by {day}")
        gaps.append(newest - branch)
    return MajorGap(sum(gaps) / len(gaps), min(gaps), max(gaps))


def days_behind_newest_major(
    document: object, window: Window, catch_up_days: int
) -> int:
    rapid = tracked_releases(
        all_releases(document, ReleaseLine.RAPID), ReleaseLine.RAPID
    )
    debuts = sorted(
        {release.published_on for release in rapid if len(release.version.numbers) == 1}
    )
    behind = 0
    for day in window.each_day():
        latest = max((debut for debut in debuts if debut <= day), default=None)
        if latest is not None and (day - latest).days < catch_up_days:
            behind += 1
    return behind


@dataclass(frozen=True)
class WeekShare:
    version: str
    week: date
    percent: float


def adoption_series(document: object) -> dict[date, float]:
    if not isinstance(document, dict):
        raise ReportDataError("the adoption report is not an object")
    data = document.get("data")
    populations = data.get("populations") if isinstance(data, dict) else None
    points = populations.get("default") if isinstance(populations, dict) else None
    if not isinstance(points, list):
        raise ReportDataError("the adoption report carries no default population")
    series: dict[date, float] = {}
    for point in points:
        if not isinstance(point, dict):
            raise ReportDataError("an adoption point is not an object")
        week, value = point.get("x"), point.get("y")
        if not isinstance(week, str) or not isinstance(value, (int, float)):
            raise ReportDataError("an adoption point has no week or value")
        series[date.fromisoformat(week)] = float(value)
    return series


def release_week_shares(
    series: Mapping[date, float], releases: Iterable[UpstreamRelease], window: Window
) -> list[WeekShare]:
    shares: list[WeekShare] = []
    for release in releases:
        if len(release.version.numbers) != 1 or release.published_on not in window:
            continue
        week = release.published_on - timedelta(days=release.published_on.weekday())
        if week in series:
            shares.append(WeekShare(str(release.version), week, series[week]))
    return sorted(shares, key=lambda share: share.week)


@dataclass(frozen=True)
class PortOutcome:
    patch: str
    conflicts: int
    files: tuple[str, ...]

    @property
    def clean(self) -> bool:
        return self.conflicts == 0


def merge_conflicts(ours: bytes, base: bytes, theirs: bytes) -> int:
    with tempfile.TemporaryDirectory(prefix="live-web-port-") as scratch:
        paths = []
        for name, content in (("ours", ours), ("base", base), ("theirs", theirs)):
            path = Path(scratch) / name
            path.write_bytes(content)
            paths.append(str(path))
        result = subprocess.run(
            ["git", "merge-file", "-p", *paths],
            capture_output=True,
            check=False,
        )
    if result.returncode < 0 or result.returncode > 127:
        raise patchset.PatchSetError(f"git merge-file failed: {result.stderr!r}")
    return result.returncode


def port_outcomes(
    patch_set: patchset.PatchSet,
    from_ref: str,
    to_ref: str,
    fetch: patchset.FetchSource,
) -> list[PortOutcome]:
    outcomes: list[PortOutcome] = []
    for patch in patch_set.patches:
        conflicts = 0
        conflicted: list[str] = []
        with tempfile.TemporaryDirectory(prefix="live-web-port-") as scratch:
            tree = Path(scratch)
            for path in patch.paths:
                if path in patch.created:
                    continue
                content = fetch(from_ref, path)
                if content is None:
                    raise patchset.PatchSetError(f"missing at {from_ref}: {path}")
                (tree / path).parent.mkdir(parents=True, exist_ok=True)
                (tree / path).write_bytes(content)
            error = patchset.apply_patch(tree, patch)
            if error is not None:
                raise patchset.PatchSetError(f"{patch.name} at {from_ref}: {error}")
            for path in patch.paths:
                if path in patch.created:
                    if fetch(to_ref, path) is not None:
                        conflicts += 1
                        conflicted.append(path)
                    continue
                base = fetch(from_ref, path)
                ours = fetch(to_ref, path)
                if base is None or ours is None:
                    raise patchset.PatchSetError(f"missing at {to_ref}: {path}")
                found = merge_conflicts(ours, base, (tree / path).read_bytes())
                if found:
                    conflicts += found
                    conflicted.append(path)
        outcomes.append(PortOutcome(patch.name, conflicts, tuple(conflicted)))
    return outcomes


@dataclass(frozen=True)
class MajorShares:
    period: date
    views: int
    percent: Mapping[str, float]

    def total(self, majors: Iterable[str]) -> float:
        return sum(self.percent.get(major, 0.0) for major in majors)


def pageview_shares(
    rows: Iterable[Mapping[str, str]],
    os_family: str,
    browser_family: str,
    window: Window,
) -> list[MajorShares]:
    views: dict[date, dict[str, int]] = {}
    for row in rows:
        week = date.fromisoformat(row["date"])
        if (
            week not in window
            or row["os_family"] != os_family
            or row["browser_family"] != browser_family
        ):
            continue
        by_major = views.setdefault(week, {})
        major = row["browser_major"]
        by_major[major] = by_major.get(major, 0) + int(row["view_count"])
    return [
        MajorShares(
            week,
            sum(by_major.values()),
            {
                major: 100 * count / sum(by_major.values())
                for major, count in by_major.items()
            },
        )
        for week, by_major in sorted(views.items())
    ]


def family_shares(
    rows: Iterable[Sequence[str]], browser_family: str
) -> dict[str, float]:
    prefix = f"{browser_family} "
    shares: dict[str, float] = {}
    for row in rows:
        if len(row) != 2 or not row[0].startswith(prefix):
            continue
        version = row[0][len(prefix) :]
        major = version.split(".", 1)[0]
        if not major.isdigit():
            continue
        shares[major] = shares.get(major, 0.0) + float(row[1])
    family = sum(shares.values())
    if not family:
        raise ReportDataError(f"the table lists no {browser_family} version")
    return {major: 100 * share / family for major, share in shares.items()}


def changed_paths(
    patch_set: patchset.PatchSet, refs: Sequence[str], fetch: patchset.FetchSource
) -> list[tuple[str, str, tuple[str, ...]]]:
    created = {path for patch in patch_set.patches for path in patch.created}
    paths = [path for path in patch_set.touched_paths() if path not in created]
    contents = {ref: {path: fetch(ref, path) for path in paths} for ref in refs}
    return [
        (
            before,
            after,
            tuple(
                path
                for path in paths
                if contents[before][path] != contents[after][path]
            ),
        )
        for before, after in itertools.pairwise(refs)
    ]


def load_advisories(directories: Iterable[Path]) -> list[Advisory]:
    return [
        parse_advisory(path.stem, path.read_text(encoding="utf-8"))
        for directory in directories
        for path in sorted(directory.glob("mfsa*.yml"))
    ]


def read_json(path: Path) -> object:
    return json.loads(path.read_text(encoding="utf-8"))


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="release_lines.py")
    commands = parser.add_subparsers(dest="command", required=True)
    cadence = commands.add_parser("cadence")
    cadence.add_argument("--product-details", type=Path, required=True)
    cadence.add_argument("--advisories", type=Path, action="append", required=True)
    cadence.add_argument("--build-minutes", type=float, required=True)
    lag = commands.add_parser("lag")
    lag.add_argument("--product-details", type=Path, required=True)
    lag.add_argument("--catch-up-days", type=int, action="append", required=True)
    adoption = commands.add_parser("adoption")
    adoption.add_argument("--product-details", type=Path, required=True)
    adoption.add_argument("--latest-version", type=Path, required=True)
    pageviews = commands.add_parser("pageviews")
    pageviews.add_argument("--table", type=Path, required=True)
    pageviews.add_argument("--os", required=True)
    pageviews.add_argument("--browser", required=True)
    statcounter = commands.add_parser("statcounter")
    statcounter.add_argument("--table", type=Path, required=True)
    statcounter.add_argument("--browser", required=True)
    for command in (pageviews, statcounter):
        command.add_argument("--major", action="append", required=True)
    churn = commands.add_parser("churn")
    churn.add_argument("refs", nargs="+")
    port = commands.add_parser("port")
    port.add_argument("from_ref")
    port.add_argument("to_ref")
    for command in (cadence, lag, adoption, pageviews):
        command.add_argument("--since", type=date.fromisoformat, required=True)
        command.add_argument("--until", type=date.fromisoformat, required=True)
    arguments = parser.parse_args(argv)
    if arguments.command == "port":
        outcomes = port_outcomes(
            patchset.PatchSet.load(),
            arguments.from_ref,
            arguments.to_ref,
            patchset.fetch_from_github,
        )
        for outcome in outcomes:
            print(
                f"{outcome.patch}\t{outcome.conflicts}\t{','.join(outcome.files) or '-'}"
            )
        return 0
    if arguments.command == "churn":
        for before, after, changed in changed_paths(
            patchset.PatchSet.load(), arguments.refs, patchset.fetch_from_github
        ):
            print(f"{before}\t{after}\t{len(changed)}\t{','.join(changed) or '-'}")
        return 0
    if arguments.command == "statcounter":
        with arguments.table.open(newline="", encoding="utf-8") as table:
            shares = family_shares(csv.reader(table), arguments.browser)
        for major in arguments.major:
            print(f"{major}\t{shares.get(major, 0.0):.1f}")
        print(f"listed\t{sum(shares.get(major, 0.0) for major in arguments.major):.1f}")
        return 0
    window = Window(arguments.since, arguments.until)
    if arguments.command == "pageviews":
        with arguments.table.open(newline="", encoding="utf-8") as table:
            weeks = pageview_shares(
                csv.DictReader(table, delimiter="\t"),
                arguments.os,
                arguments.browser,
                window,
            )
        print("\t".join(["week", "views", *arguments.major, "listed"]))
        for week in weeks:
            print(
                "\t".join(
                    [
                        str(week.period),
                        str(week.views),
                        *(
                            f"{week.percent.get(major, 0.0):.1f}"
                            for major in arguments.major
                        ),
                        f"{week.total(arguments.major):.1f}",
                    ]
                )
            )
        return 0
    document = read_json(arguments.product_details)
    if arguments.command == "cadence":
        counts = line_counts(document, load_advisories(arguments.advisories), window)
        print(
            "line\treleases\tmajors\tsecurity\tsecurity-alone\texploited\tbuild-hours"
        )
        for count in counts.values():
            print(
                f"{count.line}\t{count.releases}\t{count.majors}"
                f"\t{count.security_releases}\t{count.alone_security_releases}"
                f"\t{count.exploited_advisories}"
                f"\t{count.build_hours(arguments.build_minutes):.1f}"
            )
        return 0
    if arguments.command == "lag":
        gap = esr_major_gap(document, window)
        print(
            f"esr-majors-behind\tmean {gap.mean:.1f}\tmin {gap.smallest}"
            f"\tmax {gap.largest}\tdays {window.days}"
        )
        for catch_up in arguments.catch_up_days:
            behind = days_behind_newest_major(document, window, catch_up)
            print(f"rapid-days-one-major-behind\tcatch-up {catch_up}\t{behind}")
        return 0
    series = adoption_series(read_json(arguments.latest_version))
    rapid = all_releases(document, ReleaseLine.RAPID)
    print("version\tweek\tpercent-on-latest")
    for share in release_week_shares(series, rapid, window):
        print(f"{share.version}\t{share.week}\t{share.percent:.1f}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
