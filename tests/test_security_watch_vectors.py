from __future__ import annotations

import html
import html.entities
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import unicodedata
import unittest
from collections.abc import Callable, Iterator, Mapping, Sequence
from contextlib import contextmanager
from datetime import UTC, date, datetime
from pathlib import Path
from typing import Final, cast
from unittest import mock

from betake import security_watch
from betake.firefox_releases import (
    PRODUCT_DETAILS_URL,
    FirefoxVersion,
    ReleaseLine,
    UpstreamRelease,
    line_releases,
    running_branch,
)
from betake.security_advisories import (
    ADVISORY_LISTING_URL,
    Advisory,
    advisory_file_url,
    parse_advisory,
    reports_exploitation,
)
from betake.security_hold import (
    SecurityHold,
    SecurityStanding,
    evaluate,
    parse_watch_state,
    watch_state_path,
)
from betake.security_watch import FetchError

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "fixtures"
VECTORS_PATH = FIXTURES / "security-watch" / "vectors.json"
TABLES_PATH = ROOT / "crates" / "betake-security-watch" / "src" / "python_tables.rs"
WRITE_VARIABLE = "BETAKE_WRITE_SECURITY_WATCH_VECTORS"
ADVISORIES = "mozilla-security-advisories"
PRODUCT_DETAILS_FIXTURE = "mozilla-product-details/firefox.json"
NOW = datetime(2026, 10, 28, 12, tzinfo=UTC)
LAST_CODE_POINT = 0x10FFFF
CONSOLE_SCRIPT_MAIN_FRAME = 3
UNCAUGHT_EXCEPTION_STATUS = 1
PROCESS_CRASH_SCENARIO = "previous-state-huge-integer"
UNREACHABLE_PROXY = "http://127.0.0.1:9"
PARSE_ADVISORY_FRAME = 8
PYTHON_CRASHES = (
    ArithmeticError,
    AttributeError,
    LookupError,
    RecursionError,
    TypeError,
    ValueError,
)

Body = Mapping[str, object]


def fixture(relative: str) -> Body:
    return {"fixture": relative}


def advisory_fixture(name: str) -> Body:
    return fixture(f"{ADVISORIES}/{name}.yml")


def text(value: str) -> Body:
    return {"text": value}


def raw(value: bytes) -> Body:
    return {"hex": value.hex()}


def status(code: int) -> Body:
    return {"status": code}


def fill(head: str, count: int, tail: str) -> Body:
    return {"fill": {"head": head, "count": count, "tail": tail}}


def body_bytes(body: Body) -> bytes:
    if "fixture" in body:
        return (FIXTURES / cast("str", body["fixture"])).read_bytes()
    if "text" in body:
        return cast("str", body["text"]).encode("utf-8", "surrogatepass")
    if "fill" in body:
        spec = cast("dict[str, object]", body["fill"])
        head = cast("str", spec["head"]).encode()
        tail = cast("str", spec["tail"]).encode()
        return head + b"x" * cast("int", spec["count"]) + tail
    return bytes.fromhex(cast("str", body["hex"]))


def advisory_text(name: str) -> str:
    return body_bytes(advisory_fixture(name)).decode()


def instant(value: datetime) -> str:
    return value.isoformat()


def failure(error: BaseException) -> dict[str, str]:
    return {"crash": type(error).__name__}


def ranges(predicate: Callable[[str], bool]) -> list[tuple[int, int]]:
    found: list[tuple[int, int]] = []
    start: int | None = None
    for point in range(LAST_CODE_POINT + 2):
        inside = point <= LAST_CODE_POINT and predicate(chr(point))
        if inside and start is None:
            start = point
        elif not inside and start is not None:
            found.append((start, point - 1))
            start = None
    return found


def decimal_runs() -> list[tuple[int, int, int]]:
    runs: list[tuple[int, int, int]] = []
    for first, last in ranges(lambda c: re.fullmatch(r"\d", c) is not None):
        start = first
        for point in range(first, last + 1):
            value = unicodedata.decimal(chr(point))
            if point == start:
                runs.append((start, point, value))
            elif value == runs[-1][2] + (point - start):
                runs[-1] = (start, point, runs[-1][2])
            else:
                start = point
                runs.append((start, point, value))
    return runs


def ignorecase_letters() -> dict[str, list[int]]:
    pattern = re.compile(
        "|".join(f"({letter})" for letter in "abcdefghijklmnopqrstuvwxyz"),
        re.IGNORECASE,
    )
    found: dict[str, list[int]] = {
        letter: [] for letter in "abcdefghijklmnopqrstuvwxyz"
    }
    for point in range(LAST_CODE_POINT + 1):
        match = pattern.fullmatch(chr(point))
        if match is not None and match.lastindex is not None:
            found["abcdefghijklmnopqrstuvwxyz"[match.lastindex - 1]].append(point)
    return found


def rust_string(value: str) -> str:
    escaped = "".join(
        character
        if 0x20 <= ord(character) < 0x7F and character not in '"\\'
        else f"\\u{{{ord(character):x}}}"
        for character in value
    )
    return f'"{escaped}"'


FETCH_ONLY: Final = '#[cfg(feature = "fetch")]'


def rust_ranges(
    name: str, found: Sequence[tuple[int, ...]], kind: str, *, fetch_only: bool = False
) -> list[str]:
    lines = [FETCH_ONLY] if fetch_only else []
    lines += ["#[rustfmt::skip]", f"pub(crate) const {name}: &[{kind}] = &["]
    lines.extend(
        "    (" + ", ".join(f"0x{part:x}" for part in entry) + ")," for entry in found
    )
    lines.append("];")
    return lines


def rendered_tables() -> str:
    invalid_charrefs = cast("dict[int, str]", vars(html)["_invalid_charrefs"])
    invalid_codepoints = cast("set[int]", vars(html)["_invalid_codepoints"])
    lines = [
        (
            "// Generated by tests/test_security_watch_vectors.py from Python "
            f"{sys.version_info.major}.{sys.version_info.minor} "
            f"(Unicode {unicodedata.unidata_version})."
        ),
        "",
    ]
    lines += rust_ranges("SPACE", ranges(str.isspace), "(u32, u32)")
    lines += rust_ranges(
        "WORD",
        ranges(lambda c: re.fullmatch(r"\w", c) is not None),
        "(u32, u32)",
        fetch_only=True,
    )
    lines += rust_ranges("DECIMAL", decimal_runs(), "(u32, u32, u32)")
    lines += [
        FETCH_ONLY,
        "#[rustfmt::skip]",
        "pub(crate) const IGNORECASE: &[(char, &[u32])] = &[",
    ]
    lines += [
        f"    ('{letter}', &[" + ", ".join(f"0x{point:x}" for point in points) + "]),"
        for letter, points in ignorecase_letters().items()
    ]
    lines.append("];")
    lines += [
        FETCH_ONLY,
        "#[rustfmt::skip]",
        "pub(crate) const HTML5: &[(&str, &str)] = &[",
    ]
    lines += [
        f"    ({rust_string(name)}, {rust_string(value)}),"
        for name, value in sorted(html.entities.html5.items())
    ]
    lines.append("];")
    lines += [
        FETCH_ONLY,
        "#[rustfmt::skip]",
        "pub(crate) const INVALID_CHARREFS: &[(u32, &str)] = &[",
    ]
    lines += [
        f"    (0x{point:x}, {rust_string(value)}),"
        for point, value in sorted(invalid_charrefs.items())
    ]
    lines.append("];")
    lines += [
        FETCH_ONLY,
        "#[rustfmt::skip]",
        "pub(crate) const INVALID_CODEPOINTS: &[u32] = &[",
    ]
    lines += [f"    0x{point:x}," for point in sorted(invalid_codepoints)]
    lines.append("];")
    return "\n".join(lines) + "\n"


VERSION_TEXTS = (
    "157.0.1",
    "158.0",
    "158.0.1",
    "158.0.2",
    "159.0",
    "159",
    "153.6",
    "153.6.0",
    "115.44.0esr",
    "115.44",
    "160.0b3",
    "161.0a1",
    "",
    "esr",
    "0",
    "0.0",
    "0.0.0",
    "1.0.0.0.1",
    "01.002",
    "1..2",
    "1.",
    ".1",
    "159esr",
    "159.0ESR",
    "159.0esresr",
    "99999999999999999999999999.1",
    " 159.0 ",
    "\t159.0\n",
    "\u00a0159\u2003",
    "\x1c159\x1f",
    "\u0661\u0665\u0669.\u0660",
    "159.\uff10\uff11",
    "\U0001d7ce.1",
    "159\u200b",
    "-1",
    "+1",
    "1_0",
)

STATEMENTS = (
    "Attackers used this <b>in the  wild</b> last week.",
    (
        "We are not aware of any attacks in the wild. "
        "A second flaw was exploited in the wild."
    ),
    (
        "We presume that with enough effort some of these could have been "
        "exploited to run arbitrary code."
    ),
    "We are aware of targeted attacks in the wild abusing this flaw.",
    "To the best of our understanding, this issue was not abused in the wild.",
    "We know of none exploited in the wild.",
    "There are no reports of this in the wild.",
    "No known exploitation in the wild.",
    "IN THE WILD",
    "in\u00a0the\u2003wild",
    "in&nbsp;the&nbsp;wild",
    "in&nbspthe wild",
    "&#105;n the wild",
    "&#x49;N THE WILD",
    "&#X69;n the wild",
    "in the wild&#0;",
    "in the w&#105ld",
    "in the w&amp;ild",
    "in&#x2028;the wild",
    "in&#xd800;the wild",
    "in&#99999999999999;the wild",
    "in&#x80;the wild",
    "in&notin; the wild",
    "in&notit; the wild",
    "in &NotNestedGreaterGreater; the wild",
    "in&#128;the wild",
    "in the wıld",
    "\u0130n the wild",
    "in the wil\u0110",
    "\u0301in the wild",
    "a\u0301in the wild",
    "xin the wild",
    "_in the wild",
    "in the wild_",
    "in the wild\u0301",
    "in the wild\u00e9",
    "in the wild!",
    "in\x1cthe\x1fwild",
    "in\u0085the wild",
    "in\u180ethe wild",
    "in\u200bthe wild",
    "in the\nwild",
    "Not aware of any. In the wild.",
    "Not aware of any.In the wild.",
    "Not aware of any!\u00a0In the wild.",
    "Not aware of any<br>in the wild",
    "Not aware of any<BR />in the wild",
    "Not aware of any<br\n/>in the wild",
    "Not aware of any<br/ >in the wild",
    "Not aware of any<bR\t>in the wild",
    "Not aware of any<b r>in the wild",
    "not  aware   of\tany attacks in the wild",
    "not aware of anything in the wild",
    "not exploited in the wild",
    "notexploited in the wild",
    "has not been exploited in the wild",
    "no evidence in the wild",
    "no evidences in the wild",
    "no report in the wild",
    "no reports in the wild",
    "no reportss in the wild",
    "nothing known in the wild",
    "NO KNOWN attacks in the wild",
    "n\u0130t aware of any in the wild",
    "not aware of any in the wild",
    "not \u017feen in the wild, not abu\u017fed",
    "not abu\u017fed in the wild",
    "<p>in the</p> wild",
    "<p in the wild>",
    "in <the wild",
    "in the <wild",
    "in the w<i>ild</i>",
    "<!-- in the wild -->",
    "a.b in the wild",
    "Done?not aware of any... in the wild",
    "",
    "   ",
    "in the wilderness",
    "within the wild",
    "in the wild",
)

YAML_TEMPLATE = (
    "announced: {announced}\nfixed_in:\n- Firefox 1\nadvisories:\n"
    "  CVE-2000-1:\n    description: none\n"
)

ANNOUNCED_TEXTS = (
    "October 9, 2024",
    "July 9th, 2024",
    "December 15th, 2025",
    "Dec 10, 2024",
    "August, 2018",
    "october 9, 2024",
    "OCTOBER 9, 2024",
    "Oct 09, 2024",
    "October 1st, 2024",
    "October 2nd, 2024",
    "October 3rd, 2024",
    "October 4TH, 2024",
    "October 4thx, 2024",
    "October 21st,2024",
    "October 21st , 2024",
    "Sept 10, 2024",
    "Sep 10, 2024",
    "Augu\u017ft 9, 2024",
    "Ju\u0130y 9, 2024",
    "February 29, 2024",
    "February 29, 2023",
    "February 30, 2024",
    "October 32, 2024",
    "October 0, 2024",
    "October 31, 0000",
    "October 31, 0001",
    "Oct 1\u0663, 2024",
    "Oct 9, \u0662\u0660\u0662\u0664",
    "Oct 9, 20245",
    "Oct 9, 2024 ",
    "  Oct   9,   2024",
    "'Oct 9, 2024'",
    '"October 9th, 2024"',
    "October 9 2024",
    "9 October 2024",
    "Oct. 9, 2024",
    "Mayo 9, 2024",
    "May 9, 2024",
    "2024-10-09",
    "2024-10-09T10:00:00Z",
    "2024-10-09 10:00:00",
    "2024-1-9 1:00:00",
    "20241009",
    "~",
    "null",
    "",
    "2024",
    "October 9",
    "[October 9, 2024]",
    "{a: b}",
    "yes",
    "1.5",
    "'2024-10-09'",
    "!!str 2024-10-09",
    "! 2024-10-09",
    "2024-13-01",
    "2024-02-30",
    "2024-10-09 25:00:00",
    "2024-10-09T10:00:00.5+05:30",
)


def advisory_case(name: str, source: str) -> dict[str, object]:
    return {"name": name, "source": text(source)}


NESTING_HEAD = "fixed_in: [Firefox 1]\nadvisories: {CVE-1: {description: x}}\n"


def chain(first: str, link: str, count: int) -> str:
    links = [first] + [
        link.format(index=index, previous=index - 1) for index in range(1, count)
    ]
    return "defs: [[" + ", ".join(links) + "]]\n"


def nesting_cases() -> Iterator[dict[str, object]]:
    for depth in (255, 490):
        yield advisory_case(
            "mfsa2000-01", NESTING_HEAD + "extra: " + "[" * depth + "]" * depth + "\n"
        )
    for depth in (254, 300, 489):
        yield advisory_case(
            "mfsa2000-01",
            NESTING_HEAD + "extra: " + "[" * depth + "x" + "]" * depth + "\n",
        )
        yield advisory_case(
            "mfsa2000-01",
            NESTING_HEAD + "extra: " + "{a: " * depth + "x" + "}" * depth + "\n",
        )
    for depth in (487, 488):
        for opener in ("a:", "-"):
            nested = "".join(
                "  " * (level + 1) + opener + "\n" for level in range(depth)
            )
            yield advisory_case(
                "mfsa2000-01",
                NESTING_HEAD + "extra:\n" + nested + "  " * (depth + 1) + "x\n",
            )
    for count in (986, 987):
        for link in (
            "&a{index} {{<<: *a{previous}}}",
            "&a{index} {{<<: [*a{previous}]}}",
        ):
            yield advisory_case(
                "mfsa2000-01",
                NESTING_HEAD + chain("&a0 {k: 1}", link, count) + f"x: *a{count - 1}\n",
            )
    for count in (985, 986):
        yield advisory_case(
            "mfsa2000-01",
            NESTING_HEAD
            + chain("&a0 {<<: 5}", "&a{index} {{<<: *a{previous}}}", count)
            + f"x: *a{count - 1}\n",
        )
    for count in (980, 981):
        yield advisory_case(
            "mfsa2000-01",
            NESTING_HEAD
            + chain("&a0 {=: v}", "&a{index} {{=: *a{previous}}}", count)
            + f"x: !!str {{=: *a{count - 1}}}\n",
        )
        yield advisory_case(
            "mfsa2000-01",
            NESTING_HEAD
            + chain("&a0 {=: v}", "&a{index} {{=: *a{previous}}}", count + 1)
            + f"x: [!!str {{=: *a{count}}}]\n",
        )
    for count in (979, 980):
        yield advisory_case(
            "mfsa2000-01",
            NESTING_HEAD
            + chain("&a0 {=: [v]}", "&a{index} {{=: *a{previous}}}", count)
            + f"x: !!str {{=: *a{count - 1}}}\n",
        )
    for value in (
        "&c !!str {=: *c}",
        "!!timestamp {a: b}",
        "!!timestamp {=: 2001-01-01}",
        "!!timestamp [a]",
    ):
        yield advisory_case("mfsa2000-01", NESTING_HEAD + f"x: {value}\n")


ADVISORY_CASES: tuple[dict[str, object], ...] = (
    *(
        {"name": path.stem, "source": advisory_fixture(path.stem)}
        for path in sorted((FIXTURES / ADVISORIES).glob("*.yml"))
    ),
    *(
        advisory_case("mfsa2000-01", YAML_TEMPLATE.format(announced=announced))
        for announced in ANNOUNCED_TEXTS
    ),
    advisory_case("mfsa2000-01", "announced: May 1, 2000\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: []\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: Firefox 1\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1]\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1]\nadvisories: []\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1]\nadvisories:\n"),
    advisory_case("mfsa2000-01", ""),
    advisory_case("mfsa2000-01", "# nothing\n"),
    advisory_case("mfsa2000-01", "- a\n- b\n"),
    advisory_case("mfsa2000-01", "just text\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1]\nadvisories: {}\n---\na: 1\n"),
    advisory_case("mfsa2000-01", "---\nfixed_in: [Firefox 1]\nadvisories: {}\n...\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in:\n- Firefox 1\n advisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in:\n\t- Firefox 1\nadvisories: {}\n"),
    advisory_case("not-a-name", "fixed_in: [Firefox 1]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01.yml", "fixed_in: [Firefox 1]\nadvisories: {}\n"),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1, 159, 159.0, 1e3, 0x1F, 0o17, 017, 0b11, 1_000, "
        "1:30, 1.5e+3, .5, -.inf, .NaN, +12]\nadvisories: {}\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1, 190:20:30.15, 1_0.5, 1.e+5, 99999999999999999999999]\n"
        "advisories: {}\n",
    ),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, yes]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, y, n, Y]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, ~]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, '']\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, [a]]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, 2026-10-27]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, 0b_]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, 0x_]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, 0_]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, '=']\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, =]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, !!str 5]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, !!int '5']\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, !!int x]\nadvisories: {}\n"),
    advisory_case(
        "mfsa2000-01", "fixed_in: [Firefox 1, !!float '1']\nadvisories: {}\n"
    ),
    advisory_case(
        "mfsa2000-01", "fixed_in: [Firefox 1, !!binary aGk=]\nadvisories: {}\n"
    ),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, !custom x]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, ! 5]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, ! '5']\nadvisories: {}\n"),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1, !!python/object:os.system x]\nadvisories: {}\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in:\n- &v Firefox 159\n- *v\nadvisories:\n  CVE-1: &d\n"
        "    description: exploited in the wild\n  CVE-2: *d\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description: *nope\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "base: &b\n  description: seen in the wild\nfixed_in: [Firefox 1]\n"
        "advisories:\n  CVE-1:\n    <<: *b\n  CVE-2:\n    <<: *b\n"
        "    description: not seen\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "a: &a {description: x}\nb: &b {description: in the wild}\n"
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    <<: [*a, *b]\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    <<: 5\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n"
        "  CVE-1:\n    description: in the wild\n"
        "  CVE-2:\n    description: nothing\n"
        "  CVE-1:\n    description: nothing\n"
        "  CVE-3:\n    description: in the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n"
        "  1:\n    description: in the wild\n"
        "  1.5:\n    description: in the wild\n"
        "  0x10:\n    description: in the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n"
        "  1:\n    description: in the wild\n"
        "  1.0:\n    description: nothing\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  true:\n    description: in the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  true:\n    description: nothing\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  ~:\n    description: in the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n"
        "  2020-01-01:\n    description: in the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  ? [a]\n  : {description: x}\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1: text\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1: ~\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1: {}\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description: [in the wild]\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description: 5\n"
        "  CVE-2:\n    description: yes\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description: yes\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description: ~\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\ndescription: Reports of attacks in the wild.\n"
        "advisories:\n  CVE-1:\n    description: in the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\ndescription: 12\nadvisories: {}\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\ndescription: [x]\nadvisories: {}\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description: |\n"
        "      Line one.\n      exploited in\n      the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description: >-\n"
        "      exploited in\n\n      the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description: exploited in\n"
        "      the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n"
        '    description: "in the\\x20wild \\u00e9 \\N \\_ \\L"\n',
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n"
        '    description: "in the\\/wild"\n',
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n"
        "    description: 'it''s in the wild'\n",
    ),
    advisory_case(
        "mfsa2000-01",
        'fixed_in: [Firefox 1]\nadvisories:\n  "CVE-\\u00e9":\n'
        "    description: in the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n"
        "    description: in the wild # a comment\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description: in the\x7fwild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n"
        "    description: in the\u0085wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description: in the\x01wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "\ufefffixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n"
        "    description: in the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\r\nadvisories:\r\n  CVE-1:\r\n"
        "    description: in the wild\r\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "%YAML 1.1\n---\nfixed_in: [Firefox 1]\nadvisories: {}\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "%TAG !e! tag:yaml.org,2002:\n---\nfixed_in: [!e!str 1]\nadvisories: {}\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "{fixed_in: [Firefox 1], advisories: {CVE-1: {description: in the wild}}}\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in:\n  - Firefox  ESR\n    153.6\n  - '  Firefox 159  '\n"
        "advisories: {}\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories: {CVE-1:{description: in the wild}}\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories: {CVE-1 :{description: x}, "
        "CVE-2:{description: in the wild}, CVE-3:}\n",
    ),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, a:b]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, e?f]\nadvisories: {}\n"),
    advisory_case("mfsa2000-01", "fixed_in: [Firefox 1, :b]\nadvisories: {}\n"),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description:\tin the wild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n    description: in the\twild\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n"
        '    description: "in the\twild"\n  CVE-2:\n    description: |\n'
        "      in the\twild # not a comment\n",
    ),
    advisory_case(
        "mfsa2000-01",
        "fixed_in: [Firefox 1]\nadvisories:\n  CVE-1:\n"
        '    description: "in the\u2028wild"\n',
    ),
    *nesting_cases(),
)

FIXES_CASES = (
    ("mfsa2024-51", ReleaseLine.RAPID, "131.0.2"),
    ("mfsa2024-51", ReleaseLine.ESR, "128.3.1"),
    ("mfsa2024-51", ReleaseLine.ESR, "115.16.1"),
    ("mfsa2024-51", ReleaseLine.RAPID, "128.3.1"),
    ("mfsa2024-51", ReleaseLine.ESR, "131.0.2"),
    ("mfsa2026-118", ReleaseLine.RAPID, "159.0"),
    ("mfsa2026-120", ReleaseLine.ESR, "153.6.0"),
    ("mfsa2026-120", ReleaseLine.ESR, "153.6.1"),
    ("mfsa2022-09", ReleaseLine.RAPID, "97.3.0"),
    ("mfsa2021-32", ReleaseLine.RAPID, "1.0.1"),
)

FIXED_IN_ENTRIES = (
    "Firefox 159",
    "Firefox 159.0",
    "Firefox 159.0.0",
    "Firefox  159",
    " Firefox\t159 ",
    "Firefox ESR 153.6",
    "Firefox ESR 153.6.0",
    "Firefox\u00a0ESR\u2003153.6",
    "Firefox 159esr",
    "Firefox 159b1",
    "Firefox 159.",
    "Firefox",
    "159",
    " 159",
    "firefox 159",
    "Firefox for Android 159",
    "Firefox \u0661\u0665\u0669",
    "Firefox 159 and later",
    "Firefox\n159",
    "Thunderbird 159",
    "Firefox ESR 1.0",
    "Firefox ESR 1",
    "x Firefox 159",
)


def fixes_entry_cases() -> list[dict[str, object]]:
    cases: list[dict[str, object]] = []
    for entry in FIXED_IN_ENTRIES:
        for line in ReleaseLine:
            for version in ("159.0", "153.6", "1.0"):
                fixed = Advisory("mfsa2000-01", None, (entry,), ())
                cases.append(
                    {
                        "entry": entry,
                        "line": line.value,
                        "version": version,
                        "fixes": fixed.fixes(line, FirefoxVersion.parse(version)),
                    }
                )
    return cases


def product_details(releases: Mapping[str, object], **extra: object) -> bytes:
    return json.dumps({"releases": releases, **extra}).encode()


def release_entry(version: str, published: str, category: str) -> dict[str, object]:
    return {"version": version, "date": published, "category": category}


PRODUCT_DETAILS_CASES: tuple[tuple[Body, str], ...] = (
    (fixture(PRODUCT_DETAILS_FIXTURE), "2026-01-01"),
    (fixture(PRODUCT_DETAILS_FIXTURE), "2026-10-14"),
    (fixture(PRODUCT_DETAILS_FIXTURE), "2027-01-01"),
    (fixture(PRODUCT_DETAILS_FIXTURE), "2026-08-29"),
    (raw(b"[]"), "2026-01-01"),
    (raw(b'{"releases": {}}'), "2026-01-01"),
    (raw(b'{"releases": []}'), "2026-01-01"),
    (raw(b"{}"), "2026-01-01"),
    (
        raw(product_details({"firefox-159.0": {"category": "major", "date": "soon"}})),
        "2026-01-01",
    ),
    (
        raw(
            product_details(
                {"firefox-159.0": release_entry("159.0", "27 October 2026", "major")}
            )
        ),
        "2026-01-01",
    ),
    (
        raw(
            product_details(
                {
                    "firefox-159.0": release_entry("159.0", "2026-10-27", "major"),
                    "firefox-159.0.0": release_entry("159.0.0", "2026-10-28", "major"),
                    "firefox-158.0": release_entry("158.0", "20260901", "stability"),
                    "firefox-157.0": release_entry("157.0", "2026-W30-2", "major"),
                    "firefox-156.0": release_entry("156.0", "2026-W30", "major"),
                    "firefox-155.0": release_entry("155.0", "2026W302", "major"),
                    "firefox-154.0": release_entry("154.0", "2026072100", "major"),
                    "firefox-160.0b1": release_entry("160.0b1", "2026-11-01", "dev"),
                    "firefox-161.0": release_entry("161.0", "2026-11-02", "Major"),
                    "firefox-153.6.0esr": release_entry("153.6.0", "2026-10-27", "esr"),
                    "firefox-153.7.0ESR": release_entry("153.7.0", "2026-10-29", "esr"),
                    "devedition-162.0": release_entry("162.0", "2026-11-02", "major"),
                    "firefox-163.0": "not an entry",
                    "Firefox-164.0": release_entry("164.0", "2026-11-02", "major"),
                }
            )
        ),
        "2026-01-01",
    ),
    (raw(b'{"releases": null}'), "2026-01-01"),
    (
        raw(
            b'{"releases": {"firefox-159.0": {"category": "major", '
            b'"date": "2026-10-27", "version": "159.0"}}, '
            b'"releases": {"firefox-158.0": {"category": "major", '
            b'"date": "2026-10-20", "version": "158.0"}}}'
        ),
        "2026-01-01",
    ),
    (
        raw(
            b'{"releases": {"firefox-159.0": {"category": "major", '
            b'"date": "2026-10-27", "version": "159.0", "build_number": NaN, '
            b'"x": Infinity, "y": -Infinity, "z": 1e999, "w": 12345678901234567890}}}'
        ),
        "2026-01-01",
    ),
    (
        raw(
            b'\xef\xbb\xbf{"releases": {"firefox-159.0": {"category": "major", '
            b'"date": "2026-10-27", "version": "159.0"}}}'
        ),
        "2026-01-01",
    ),
    (
        raw(
            '{"releases": {"firefox-159.0": {"category": "major", '
            '"date": "2026-10-27", "version": "159.0"}}}'.encode("utf-16-le")
        ),
        "2026-01-01",
    ),
    (
        raw(
            '{"releases": {"firefox-159.0": {"category": "major", '
            '"date": "2026-10-27", "version": "159.0"}}}'.encode("utf-16")
        ),
        "2026-01-01",
    ),
    (
        raw(
            '{"releases": {"firefox-159.0": {"category": "major", '
            '"date": "2026-10-27", "version": "159.0"}}}'.encode("utf-32-be")
        ),
        "2026-01-01",
    ),
    (
        raw(
            b'{"releases": {"firefox-159.0": {"category": "major", '
            b'"date": "2026-10-27", "version": "159.0\\ud800"}}}'
        ),
        "2026-01-01",
    ),
    (
        raw(
            b'{"releases": {"firefox-159.0": {"category": "major", '
            b'"date": "2026-10-27", "version": "\\u0031\\u0035\\u0039"}}}'
        ),
        "2026-01-01",
    ),
    (
        raw(
            b'{"releases": {"firefox-159.0": {"category": "major", '
            b'"date": "2026-10-27", "version": 159}}}'
        ),
        "2026-01-01",
    ),
    (
        raw(
            b'{"releases": {"firefox-159.0": {"category": ["major"], '
            b'"date": "2026-10-27", "version": "159.0"}}}'
        ),
        "2026-01-01",
    ),
    (
        raw(
            b'{"releases": {"firefox-159.0esr": {"category": ["major"], '
            b'"date": "2026-10-27", "version": "159.0"}}}'
        ),
        "2026-01-01",
    ),
    (
        raw(
            b'{"releases": {"firefox-159.0": {"category": {"a": 1}, '
            b'"date": "2026-10-27", "version": "159.0"}}}'
        ),
        "2026-01-01",
    ),
    (
        raw(
            b'{"releases": {"firefox-159.0": {"category": "major", '
            b'"date": "2026-10-27", "version": "159.0"},}}'
        ),
        "2026-01-01",
    ),
    (raw(b'{"releases": {"firefox-1": {"category": "major",'), "2026-01-01"),
    (raw(b"\xff\xfe\x00"), "2026-01-01"),
    (raw(b'{"a": "\xff"}'), "2026-01-01"),
    (raw(b'{"a": "\x01"}'), "2026-01-01"),
    (raw(b'{"a": 1' + b"0" * 4300 + b"}"), "2026-01-01"),
    (raw(b'{"a": ' + b"[" * 200 + b"]" * 200 + b"}"), "2026-01-01"),
    (raw(b" \t\r\n" + b'{"releases": {}}'), "2026-01-01"),
    (raw(b'{"releases": {}}\x0c'), "2026-01-01"),
    (raw(b'{"releases": {}} x'), "2026-01-01"),
    (raw(b"{'releases': {}}"), "2026-01-01"),
    (
        raw(
            b'{"releases": {"firefox-1": {"category": "major", "date": "2026-10-27", '
            b'"version": "1"}}, "n": -0, "m": 1.5E+3, "k": -12.0e-2}'
        ),
        "2026-01-01",
    ),
    (raw(b'{"n": 01}'), "2026-01-01"),
    (raw(b'{"n": -}'), "2026-01-01"),
    (raw(b'{"n": .5}'), "2026-01-01"),
    (raw(b'{"n": tru}'), "2026-01-01"),
    (raw(b'{"n": "\\x"}'), "2026-01-01"),
    (raw(b"\x00{}"), "2026-01-01"),
    (raw(b""), "2026-01-01"),
    (raw(b'"text"'), "2026-01-01"),
)


def released(version: str, published: str) -> UpstreamRelease:
    return UpstreamRelease(FirefoxVersion.parse(version), date.fromisoformat(published))


BRANCH_RELEASES = (
    ("157.0.1", "2026-09-29"),
    ("158.0", "2026-10-13"),
    ("158.0.1", "2026-10-20"),
    ("159.0", "2026-10-27"),
)
ESR_RELEASES = (
    ("115.44", "2026-10-27"),
    ("153.0", "2026-07-21"),
    ("153.5.1", "2026-10-13"),
    ("153.6", "2026-10-27"),
)
END_OF_LIFE_RELEASES = (
    ("153.11", "2027-05-18"),
    ("175.0", "2027-05-18"),
    ("153.12", "2027-06-15"),
    ("175.2", "2027-06-15"),
    ("175.3", "2027-07-13"),
    ("175.4", "2027-08-10"),
)

BRANCH_CASES: tuple[tuple[ReleaseLine, str, tuple[tuple[str, str], ...]], ...] = (
    (ReleaseLine.RAPID, "158.0", BRANCH_RELEASES),
    (ReleaseLine.RAPID, "159.0", BRANCH_RELEASES),
    (ReleaseLine.RAPID, "160.0", BRANCH_RELEASES),
    (ReleaseLine.RAPID, "1.0", ()),
    (ReleaseLine.ESR, "115.44", ESR_RELEASES),
    (ReleaseLine.ESR, "115.43", ESR_RELEASES),
    (ReleaseLine.ESR, "153.5.1", ESR_RELEASES),
    (ReleaseLine.ESR, "153.12", END_OF_LIFE_RELEASES),
    (ReleaseLine.ESR, "153.11", END_OF_LIFE_RELEASES),
    (ReleaseLine.ESR, "153.12", (("115.44", "2026-10-27"), ("175.3", "2027-07-13"))),
    (ReleaseLine.ESR, "140.0", ()),
    (
        ReleaseLine.ESR,
        "153.6",
        (("153.6", "2026-10-27"), ("153.6", "2026-10-28"), ("175.0", "2026-10-28")),
    ),
)


def watched_json(
    version: str,
    published_on: str,
    verdict: str = "not_exploited",
    advisory: str | None = "mfsa2026-118",
    exploited: Sequence[str] = (),
) -> dict[str, object]:
    return {
        "version": version,
        "published_on": published_on,
        "verdict": verdict,
        "advisory": None if verdict == "unknown" else advisory,
        "exploited": list(exploited),
    }


def state_json(
    *releases: Mapping[str, object],
    line: str = "rapid",
    checked_at: str | None = "2026-10-27T00:00:00+00:00",
    releases_failed_at: str | None = None,
    advisories_failed_at: str | None = None,
) -> str:
    return json.dumps(
        {
            "format": 1,
            "line": line,
            "releases": list(releases),
            "releases_checked_at": checked_at,
            "releases_failed_at": releases_failed_at,
            "advisories_failed_at": advisories_failed_at,
        }
    )


BEHIND = state_json(
    watched_json("158.0.1", "2026-10-20"), watched_json("159.0", "2026-10-27")
)
EXPLOITED_159 = state_json(
    watched_json("158.0.1", "2026-10-20"),
    watched_json("159.0", "2026-10-27", "exploited", exploited=("CVE-2024-9680",)),
)


def end_of_life_state(checked_at: str, exploited: Sequence[str] = ()) -> str:
    return state_json(
        watched_json("153.12", "2027-06-15"),
        watched_json("175.2", "2027-06-15"),
        watched_json(
            "175.3",
            "2027-07-13",
            "exploited" if exploited else "not_exploited",
            exploited=exploited,
        ),
        line="esr",
        checked_at=checked_at,
    )


HOLD_PAYLOADS: tuple[Body, ...] = (
    text(BEHIND),
    text(EXPLOITED_159),
    text(end_of_life_state("2027-07-20T00:00:00+00:00")),
    raw(b""),
    raw(b"{"),
    raw(b"[]"),
    raw(b'{"format": 2}'),
    raw(b'{"format": 1, "line": "rapid", "releases": [{"version": "x"}]}'),
    raw(
        b'{"format": 1, "line": "rapid", "releases": ['
        b'{"version": "159.0", "published_on": "2026-10-27", '
        b'"verdict": "exploited", "advisory": "mfsa2026-118", "exploited": []}]}'
    ),
    raw(
        b'{"format": 1, "line": "rapid", "releases": [], '
        b'"releases_checked_at": "2026-10-27T00:00:00"}'
    ),
    text('{"format": 1, "line": "rapid", "releases": []}'),
    text('{"format": 1.0, "line": "esr", "releases": []}'),
    text('{"format": true, "line": "esr", "releases": []}'),
    text('{"format": "1", "line": "esr", "releases": []}'),
    text('{"format": 1, "line": "ESR", "releases": []}'),
    text('{"format": 1, "line": 1, "releases": []}'),
    text('{"format": 1, "line": "rapid", "releases": {}}'),
    text('{"format": 1, "line": "rapid", "releases": [], "extra": [1, 2]}'),
    text('{"format": 1, "format": 2, "line": "rapid", "releases": []}'),
    text('{"format": 2, "format": 1, "line": "rapid", "releases": []}'),
    text('{"format": 1, "line": "rapid", "releases": [], "releases_checked_at": 5}'),
    *(
        text(
            '{"format": 1, "line": "rapid", "releases": [], '
            f'"releases_checked_at": {json.dumps(value)}}}'
        )
        for value in (
            "2026-10-27T00:00:00+00:00",
            "2026-10-27T00:00:00Z",
            "2026-10-27T00:00:00z",
            "2026-10-27T00:00:00.5+00:00",
            "2026-10-27T00:00:00,123456789+00:00",
            "2026-10-27T00:00:00.000001-00:00",
            "2026-10-27T05:30:00+05:30",
            "2026-10-27T05:30:00-05:30",
            "2026-10-27T05:30:00+0530",
            "2026-10-27T05:30:00+05",
            "2026-10-27T05:30:00+05:30:15",
            "2026-10-27T05:30:00+05:30:15.25",
            "2026-10-27T05:30:00-00:00:00.5",
            "2026-10-27T05:30:00+00:00:01.5",
            "2026-10-27T05:30:00-00:00:01.5",
            "2026-10-27T05:30:00+05:75",
            "2026-10-27T05:30:00+23:59",
            "2026-10-27T05:30:00+24:00",
            "2026-10-27T05:30:00+5:30",
            "2026-10-27T05:30:00+05:3",
            "2026-10-27T05:30:00+05:30Z",
            "2026-10-27 05:30:00+00:00",
            "2026-10-27x05:30:00+00:00",
            "2026-10-27\u00e905:30:00+00:00",
            "2026-10-27\ud80005:30:00+00:00",
            "20261027T053000+0000",
            "20261027T0530+00:00",
            "20261027T05+00:00",
            "2026-10-27T05:30+00:00",
            "2026-10-27T05+00:00",
            "2026-10-27T0530:00+00:00",
            "2026-10-27T05:3000+00:00",
            "2026-10-27T05:30:00:99+00:00",
            "2026-10-27T053000.5+00:00",
            "2026-10-27T0530001+00:00",
            "2026-10-27T05:30:00.+00:00",
            "2026-10-27T05:30:00.1234567+00:00",
            "2026-10-27T05:30:00.12a+00:00",
            "2026-10-27T24:00:00+00:00",
            "2026-10-27T23:60:00+00:00",
            "2026-10-27T23:59:60+00:00",
            "2026-02-29T00:00:00+00:00",
            "2028-02-29T00:00:00+00:00",
            "2026-W44-2T00:00:00+00:00",
            "2026-W44T00:00:00+00:00",
            "2026W442T00:00:00+00:00",
            "2026W44T00:00:00+00:00",
            "2026-W53-1T00:00:00+00:00",
            "2026-W00-1T00:00:00+00:00",
            "2026-W44-8T00:00:00+00:00",
            "2026-W44-12:00:00+00:00",
            "2026-W4412:00:00+00:00",
            "2026102700:00:00+00:00",
            "2026-10-27T",
            "2026-10-27",
            "2026-10-27+00:00",
            "0001-01-01T00:00:00+00:00",
            "9999-12-31T23:59:59.999999+00:00",
            "0000-01-01T00:00:00+00:00",
            "2026-10-27T00:00:00+00:00 ",
            " 2026-10-27T00:00:00+00:00",
            "\uff12026-10-27T00:00:00+00:00",
            "2026-10-27T00:00:00-",
            "2026-10-27T00:00:00+",
            "2026-10-27T00:00:00+0",
            "2026-10-27T00:00:00+000",
            "2026-10-27T00:00:00Z00",
            "2026-1-27T00:00:00+00:00",
            "2026-10-2",
            "short",
        )
    ),
    *(
        text(
            '{"format": 1, "line": "rapid", "releases": ['
            f'{{"version": {json.dumps(version)}, "published_on": '
            f'{json.dumps(published_on)}, "verdict": "unknown", "advisory": null, '
            '"exploited": []}]}'
        )
        for version, published_on in (
            ("159.0.0", "2026-10-27"),
            ("159", "20261027"),
            ("159esr", "2026-W44-2"),
            ("159", "2026-W44"),
            ("159", "2026W442"),
            ("159", "2026W44"),
            ("159", "2026102700"),
            ("159", "2026-10-2"),
            ("159", "2026-1027"),
            ("159", "2026-10-27T00:00"),
            ("159", "2026-02-30"),
            ("159", "0000-01-01"),
            (" 159 ", "2026-10-27"),
            ("\u0661\u0665\u0669", "2026-10-27"),
            ("159", "\u0662026-10-27"),
            ("159b1", "2026-10-27"),
        )
    ),
    text(
        '{"format": 1, "line": "rapid", "releases": [{"version": "159", '
        '"published_on": "2026-10-27", "verdict": "exploited", "advisory": null, '
        '"exploited": ["CVE-1"]}]}'
    ),
    text(
        '{"format": 1, "line": "rapid", "releases": [{"version": "159", '
        '"published_on": "2026-10-27", "verdict": "not_exploited", '
        '"advisory": null, "exploited": []}]}'
    ),
    text(
        '{"format": 1, "line": "rapid", "releases": [{"version": "159", '
        '"published_on": "2026-10-27", "verdict": "unknown", '
        '"advisory": "anything \\ud800 \\u00e9 \\u20ac \\ud83d\\ude00", '
        '"exploited": []}]}'
    ),
    text(
        '{"format": 1, "line": "rapid", "releases": [{"version": "159", '
        '"published_on": "2026-10-27", "verdict": "unknown", '
        '"advisory": "x", "exploited": ["CVE-1"]}]}'
    ),
    text(
        '{"format": 1, "line": "rapid", "releases": [{"version": "159", '
        '"published_on": "2026-10-27", "verdict": "exploited", '
        '"advisory": "x", "exploited": ["CVE-\\u00e9", "\\n\\"\\\\", "\\u007f"]}]}'
    ),
    text(
        '{"format": 1, "line": "rapid", "releases": [{"version": "159", '
        '"published_on": "2026-10-27", "verdict": "exploited", '
        '"advisory": "x", "exploited": ["CVE-1", 2]}]}'
    ),
    text(
        '{"format": 1, "line": "rapid", "releases": [{"version": "159", '
        '"published_on": "2026-10-27", "verdict": "Exploited", '
        '"advisory": "x", "exploited": ["CVE-1"]}]}'
    ),
    text(
        '{"format": 1, "line": "rapid", "releases": [{"version": "159", '
        '"published_on": "2026-10-27", "verdict": "unknown", '
        '"advisory": 5, "exploited": []}]}'
    ),
    text(
        '{"format": 1, "line": "rapid", "releases": [{"version": "159", '
        '"published_on": "2026-10-27", "verdict": "unknown", '
        '"exploited": []}]}'
    ),
    text(
        '{"format": 1, "line": "rapid", "releases": [{"version": "159", '
        '"published_on": "2026-10-27", "verdict": "unknown", '
        '"advisory": null}]}'
    ),
    text('{"format": 1, "line": "rapid", "releases": [5]}'),
    text(
        '{"format": 1, "line": "rapid", "releases": [{"version": 159, '
        '"published_on": "2026-10-27", "verdict": "unknown", '
        '"advisory": null, "exploited": []}]}'
    ),
    raw(b'\xef\xbb\xbf{"format": 1, "line": "rapid", "releases": []}'),
    raw(b'{"format": 1, "line": "rapid", "releases": [], "x": "\xff"}'),
    raw(b'{"format": 1, "line": "rapid", "releases": [], "x": NaN}'),
    raw(b'{"format": 1, "line": "rapid", "releases": [], "x": 1' + b"0" * 4300 + b"}"),
    raw(b'{"format": 1, "line": "rapid", "releases": []} \n'),
    raw(b'{"format": 1, "line": "rapid", "releases": []}\x00'),
    fill('{"format": 1, "line": "rapid", "releases": [], "pad": "', 1 << 20, '"}'),
)


EVALUATION_CASES: tuple[tuple[str, str, str | None, str, bool], ...] = (
    ("rapid", "159.0", BEHIND, "2026-10-27T05:00:00+00:00", True),
    ("rapid", "158.0.1", BEHIND, "2026-11-02T23:59:00+00:00", True),
    ("rapid", "158.0.1", BEHIND, "2026-11-03T00:00:00+00:00", True),
    ("rapid", "158.0.1", BEHIND, "2026-11-03T00:00:00+00:00", False),
    ("rapid", "158.0.1", BEHIND, "2026-10-28T06:00:00+00:00", True),
    ("rapid", "158.0.1", BEHIND, "2026-10-27T00:00:00.000001+00:00", True),
    ("rapid", "158.0.1", BEHIND, "2026-10-27T03:15:00+00:00", True),
    ("rapid", "158.0.1", BEHIND, "2026-10-27T00:03:00+00:00", True),
    ("rapid", "158.0.1", BEHIND, "2026-10-27T00:09:00+00:00", True),
    ("rapid", "158.0.1", BEHIND, "2026-10-27T00:15:00+00:00", True),
    ("rapid", "158.0.1", BEHIND, "2026-10-27T00:20:59.999999+00:00", True),
    ("rapid", "158.0.1", BEHIND, "2026-10-26T00:00:00+00:00", True),
    ("rapid", "158.0.1", BEHIND, "0001-01-01T00:00:00+00:00", True),
    ("rapid", "158.0.1", BEHIND, "9999-12-31T23:59:59.999999+00:00", True),
    ("rapid", "158.0.1", BEHIND, "2026-10-28T03:00:00+05:00", True),
    (
        "rapid",
        "158.0.1",
        state_json(
            watched_json("158.0.1", "2026-10-13"),
            watched_json("158.0.2", "2026-10-21"),
            watched_json("159.0", "2026-10-27"),
        ),
        "2026-10-28T00:00:00+00:00",
        True,
    ),
    ("rapid", "158.0.1", EXPLOITED_159, "2026-10-27T00:00:00+00:00", True),
    (
        "rapid",
        "158.0.1",
        state_json(
            watched_json(
                "158.0.1", "2026-10-20", "exploited", exploited=("CVE-2024-9680",)
            )
        ),
        "2026-10-27T00:00:00+00:00",
        True,
    ),
    (
        "esr",
        "153.5.1",
        state_json(
            watched_json("153.5.1", "2026-10-20"),
            watched_json("153.6", "2026-10-27"),
            watched_json("115.44", "2026-10-01"),
            line="esr",
        ),
        "2026-11-03T00:00:00+00:00",
        True,
    ),
    (
        "esr",
        "153.6",
        state_json(
            watched_json("153.5.1", "2026-10-20"),
            watched_json("153.6", "2026-10-27"),
            watched_json("115.44", "2026-10-01"),
            line="esr",
        ),
        "2026-11-03T00:00:00+00:00",
        True,
    ),
    (
        "esr",
        "153.12",
        state_json(
            watched_json("153.12", "2027-06-15"),
            watched_json("175.0", "2027-05-18"),
            watched_json("175.2", "2027-06-15"),
            line="esr",
            checked_at="2027-07-01T00:00:00+00:00",
        ),
        "2027-07-01T00:00:00+00:00",
        True,
    ),
    (
        "esr",
        "153.12",
        end_of_life_state("2027-07-19T23:59:59+00:00"),
        "2027-07-19T23:59:59+00:00",
        True,
    ),
    (
        "esr",
        "153.12",
        end_of_life_state("2027-07-20T00:00:00+00:00"),
        "2027-07-20T00:00:00+00:00",
        True,
    ),
    (
        "esr",
        "153.12",
        end_of_life_state("2027-07-13T00:00:00+00:00", ("CVE-2027-0001",)),
        "2027-07-13T00:00:00+00:00",
        True,
    ),
    ("rapid", "158.0.1", None, "2026-10-27T00:00:00+00:00", True),
    ("rapid", "158.0.1", None, "2026-10-27T00:00:00+00:00", False),
    ("esr", "158.0.1", BEHIND, "2026-11-03T00:00:00+00:00", True),
    (
        "rapid",
        "158.0.1",
        state_json(
            watched_json("158.0.1", "2026-10-20"),
            watched_json("159.0", "2026-10-27"),
            releases_failed_at="2026-11-03T00:00:00+00:00",
        ),
        "2026-11-03T00:00:00+00:00",
        True,
    ),
    (
        "rapid",
        "158.0.1",
        state_json(
            watched_json("158.0.1", "2026-10-20"),
            watched_json("159.0", "2026-10-27"),
            releases_failed_at="2026-10-27T00:00:00+00:00",
        ),
        "2026-10-27T01:00:00+00:00",
        True,
    ),
    (
        "rapid",
        "158.0.1",
        state_json(
            watched_json("158.0.1", "2026-10-20"),
            watched_json("159.0", "2026-10-27"),
            checked_at=None,
        ),
        "2026-10-27T01:00:00+00:00",
        True,
    ),
    ("rapid", "159.0", BEHIND, "2026-10-28T00:00:00+00:00", True),
    ("rapid", "159.0", BEHIND, "2026-10-28T00:00:00.000001+00:00", True),
    (
        "rapid",
        "158.0.1",
        state_json(
            watched_json("158.0.1", "2026-10-20"),
            watched_json("159.0", "2026-10-27", "unknown"),
        ),
        "2026-10-27T00:00:00+00:00",
        True,
    ),
    (
        "rapid",
        "158.0.1",
        state_json(
            watched_json("158.0.1", "2026-10-20"),
            watched_json("159.0", "2026-10-27", "unknown"),
        ),
        "2026-11-03T00:00:00+00:00",
        True,
    ),
    (
        "rapid",
        "158.0.1",
        state_json(
            watched_json("158.0.1", "2026-10-20"),
            watched_json("159.0", "2026-10-27"),
            advisories_failed_at="2026-10-27T00:00:00+00:00",
        ),
        "2026-10-27T00:00:00+00:00",
        True,
    ),
    (
        "rapid",
        "159.0",
        state_json(
            watched_json("158.0.1", "2026-10-20"),
            watched_json("159.0", "2026-10-27"),
            advisories_failed_at="2026-10-27T00:00:00+00:00",
        ),
        "2026-10-27T00:00:00+00:00",
        True,
    ),
    (
        "rapid",
        "158.0.1",
        state_json(
            watched_json("158.0.1", "2026-10-20"),
            watched_json("159.0", "2026-10-27", "exploited", exploited=("A", "B")),
            watched_json("159.0.1", "2026-10-29", "exploited", exploited=("C",)),
            watched_json("159.0", "2026-10-27", "exploited", exploited=("D",)),
            checked_at="2026-10-27T05:30:00+05:30",
        ),
        "2026-10-30T00:00:00+00:00",
        True,
    ),
    (
        "rapid",
        "158.0.1",
        state_json(
            watched_json("159.0", "2026-10-27"),
            watched_json("159.0", "2026-10-25"),
        ),
        "2026-10-30T00:00:00+00:00",
        True,
    ),
    (
        "rapid",
        "158.0.1",
        state_json(watched_json("159.0", "9999-12-31")),
        "2026-10-30T00:00:00+00:00",
        True,
    ),
    (
        "rapid",
        "158.0.1",
        state_json(watched_json("159.0", "0001-01-01")),
        "2026-10-30T00:00:00+00:00",
        True,
    ),
)


HOLD_SEQUENCES: tuple[tuple[str, tuple[tuple[str, str | None, str], ...]], ...] = (
    ("158.0.1", (("absent", None, "2026-11-03T00:00:00+00:00"),)),
    ("158.0.1", (("write", "{not json", "2026-11-03T00:00:00+00:00"),)),
    (
        "158.0.1",
        (
            ("replace", BEHIND, "2026-10-27T00:00:00+00:00"),
            ("write", "{truncated", "2026-11-03T00:00:00+00:00"),
            ("same", None, "2026-11-04T00:00:00+00:00"),
        ),
    ),
    (
        "158.0.1",
        (
            (
                "replace",
                state_json(
                    watched_json(
                        "159.0", "2026-10-27", "exploited", exploited=("CVE-1",)
                    )
                ),
                "2026-10-27T00:00:00+00:00",
            ),
            ("remove", None, "2026-10-27T00:00:00+00:00"),
        ),
    ),
    (
        "158.0.1",
        (
            (
                "replace",
                state_json(watched_json("158.0.1", "2026-10-27")),
                "2026-10-27T00:00:00+00:00",
            ),
            (
                "replace",
                state_json(
                    watched_json(
                        "159.0", "2026-10-27", "exploited", exploited=("CVE-1",)
                    )
                ),
                "2026-10-27T00:00:00+00:00",
            ),
            ("replace", "[]", "2026-10-27T00:00:00+00:00"),
            (
                "replace",
                state_json(watched_json("158.0.1", "2026-10-27")),
                "2026-10-27T00:00:00+00:00",
            ),
        ),
    ),
    ("159.0", (("replace", BEHIND, "2026-11-04T00:00:00+00:00"),)),
    ("158.0.1", (("replace", BEHIND, "2026-11-04T00:00:00+00:00"),)),
    ("158.0.1", (("directory", None, "2026-11-04T00:00:00+00:00"),)),
)


def listing(*names: str) -> Body:
    return text(
        json.dumps(
            [{"name": f"{name}.yml", "type": "file"} for name in names]
            + [{"name": "README.md", "type": "file"}]
        )
    )


def exploited_159() -> Body:
    return text(
        advisory_text("mfsa2026-118").replace(
            "advisories:\n",
            "advisories:\n  CVE-2024-9680:\n    description: |\n"
            "      We have had reports of this vulnerability being exploited in the "
            "wild.\n",
            1,
        )
    )


def exploited_159_as(advisories: str) -> Body:
    return text(advisory_text("mfsa2026-118").replace("advisories:\n", advisories, 1))


LISTING_2026 = ADVISORY_LISTING_URL.format(year=2026)


def mozilla(**overrides: Body) -> dict[str, Body]:
    responses: dict[str, Body] = {
        PRODUCT_DETAILS_URL: fixture(PRODUCT_DETAILS_FIXTURE),
        LISTING_2026: listing("mfsa2026-67", "mfsa2026-118", "mfsa2026-120"),
        advisory_file_url("mfsa2026-67"): advisory_fixture("mfsa2026-67"),
        advisory_file_url("mfsa2026-118"): advisory_fixture("mfsa2026-118"),
        advisory_file_url("mfsa2026-120"): advisory_fixture("mfsa2026-120"),
    }
    responses.update(overrides)
    return responses


def later_esr_details() -> Body:
    details = json.loads(body_bytes(fixture(PRODUCT_DETAILS_FIXTURE)))
    details["releases"]["firefox-153.7.0esr"] = {
        **details["releases"]["firefox-153.6.0esr"],
        "date": "2026-11-24",
        "version": "153.7.0",
    }
    return text(json.dumps(details))


def later_esr_advisory() -> Body:
    return text(
        advisory_text("mfsa2026-120")
        .replace("Firefox ESR 153.6", "Firefox ESR 153.7")
        .replace(
            "advisories:\n",
            "advisories:\n  CVE-2026-0001:\n    description: |\n"
            "      We have had reports of this vulnerability being exploited "
            "in the wild.\n",
            1,
        )
    )


def details_with(**releases: Mapping[str, object]) -> Body:
    return text(product_details(dict(releases)).decode())


def one_release(published: str, category: object = "major") -> Body:
    return text(
        json.dumps(
            {
                "releases": {
                    "firefox-159.0": {
                        "version": "159.0",
                        "date": published,
                        "category": category,
                    }
                }
            }
        )
    )


def announced_as(announced: str) -> Body:
    return text(
        advisory_text("mfsa2026-118").replace(
            "announced: October 27, 2026", f"announced: {announced}"
        )
    )


Step = dict[str, object]


def step(
    now: str,
    responses: Mapping[str, Body],
    *,
    line: str | None = None,
    previous: Body | None = None,
) -> Step:
    found: Step = {"now": now, "responses": dict(responses)}
    if line is not None:
        found["line"] = line
    if previous is not None:
        found["previous"] = previous
    return found


T0 = "2026-10-28T12:00:00+00:00"
T1H = "2026-10-28T13:00:00+00:00"
T6H = "2026-10-28T18:00:00+00:00"
T1D = "2026-10-29T12:00:00+00:00"
T2D = "2026-10-30T12:00:00+00:00"
T9D = "2026-11-06T12:00:00+00:00"

WATCH_SCENARIOS: tuple[tuple[str, tuple[Step, ...]], ...] = (
    ("rapid-first-watch", (step(T0, mozilla()),)),
    ("esr-first-watch", (step(T0, mozilla(), line="esr"),)),
    (
        "later-esr-major-exploited",
        (
            step(
                "2026-11-24T18:00:00+00:00",
                mozilla(
                    **{
                        PRODUCT_DETAILS_URL: later_esr_details(),
                        LISTING_2026: listing("mfsa2026-120", "mfsa2026-130"),
                        advisory_file_url("mfsa2026-130"): later_esr_advisory(),
                    }
                ),
                line="esr",
            ),
        ),
    ),
    (
        "exploited-release",
        (step(T0, mozilla(**{advisory_file_url("mfsa2026-118"): exploited_159()})),),
    ),
    (
        "escaped-surrogate-in-a-description-still-reports-exploitation",
        (
            step(
                T0,
                mozilla(
                    **{
                        advisory_file_url("mfsa2026-118"): exploited_159_as(
                            "advisories:\n  CVE-2024-9680:\n    description: "
                            '"actively exploited in the wild \\uD800"\n'
                        )
                    }
                ),
            ),
        ),
    ),
    (
        "tab-after-a-description-key-leaves-advisories-unread",
        (
            step(
                T0,
                mozilla(
                    **{
                        advisory_file_url("mfsa2026-118"): exploited_159_as(
                            "advisories:\n  CVE-2024-9680:\n    description:\t"
                            "Exploited in the wild.\n"
                        )
                    }
                ),
            ),
        ),
    ),
    (
        "compact-flow-mapping-reports-exploitation",
        (
            step(
                T0,
                mozilla(
                    **{
                        advisory_file_url("mfsa2026-118"): exploited_159_as(
                            "advisories: {CVE-2024-9680:{description: "
                            "Exploited in the wild.}}\nextra:\n"
                        )
                    }
                ),
            ),
        ),
    ),
    (
        "product-details-failure-keeps-releases",
        (
            step(T0, mozilla()),
            step(T6H, mozilla(**{PRODUCT_DETAILS_URL: status(503)})),
        ),
    ),
    (
        "advisory-failure-keeps-verdicts",
        (
            step(T0, mozilla()),
            step(
                T1H,
                mozilla(
                    **{
                        LISTING_2026: status(403),
                        advisory_file_url("mfsa2026-118"): status(500),
                    }
                ),
            ),
        ),
    ),
    (
        "first-watch-without-advisories",
        (step(T0, mozilla(**{LISTING_2026: status(403)})),),
    ),
    (
        "exploitation-sticks",
        (
            step(T0, mozilla()),
            step(T1D, mozilla(**{advisory_file_url("mfsa2026-118"): exploited_159()})),
            step(T2D, mozilla()),
        ),
    ),
    ("settled-not-refetched", (step(T0, mozilla()), step(T9D, mozilla()))),
    (
        "scan-stops-at-older-advisories",
        (
            step(
                T0,
                mozilla(
                    **{
                        LISTING_2026: listing(
                            "mfsa2026-01", "mfsa2026-67", "mfsa2026-120"
                        )
                    }
                ),
            ),
        ),
    ),
    ("old-releases-not-looked-up", (step(T9D, mozilla()),)),
    ("nothing-reachable", (step(T0, {}),)),
    ("nothing-reachable-esr", (step(T0, {}, line="esr"),)),
    (
        "both-sources-fail-after-success",
        (step(T0, mozilla()), step(T1H, {})),
    ),
    (
        "line-change-drops-carried-releases",
        (step(T0, mozilla()), step(T1H, mozilla(), line="esr")),
    ),
    (
        "line-change-with-failure",
        (step(T0, mozilla()), step(T1H, {}, line="esr")),
    ),
    (
        "listing-is-not-a-list",
        (step(T0, mozilla(**{LISTING_2026: text('{"name": "mfsa2026-118.yml"}')})),),
    ),
    (
        "listing-is-not-json",
        (step(T0, mozilla(**{LISTING_2026: text("<html>")})),),
    ),
    (
        "listing-sorts-numbers",
        (
            step(
                T0,
                mozilla(
                    **{
                        LISTING_2026: text(
                            json.dumps(
                                [
                                    {"name": "mfsa2026-9.yml"},
                                    {"name": "mfsa2026-118.yml"},
                                    {"name": "mfsa2026-0118.yml"},
                                    {"name": "mfsa2026-12.yml"},
                                    {"name": "mfsa2026-120.yml"},
                                    {"name": "mfsa2026-118.YML"},
                                    {"name": "mfsa2026-x.yml"},
                                    {"name": "mfsa26-1.yml"},
                                    {"name": 5},
                                    "mfsa2026-200.yml",
                                    {"other": "mfsa2026-201.yml"},
                                ]
                            )
                        ),
                        advisory_file_url("mfsa2026-0118"): advisory_fixture(
                            "mfsa2026-118"
                        ),
                    }
                ),
            ),
        ),
    ),
    (
        "advisory-file-unreadable",
        (step(T0, mozilla(**{advisory_file_url("mfsa2026-118"): raw(b"\xff\xfe")})),),
    ),
    (
        "advisory-file-not-an-advisory",
        (step(T0, mozilla(**{advisory_file_url("mfsa2026-118"): text("- a\n")})),),
    ),
    (
        "advisory-file-missing",
        (step(T0, mozilla(**{advisory_file_url("mfsa2026-118"): status(404)})),),
    ),
    (
        "advisory-with-invalid-timestamp",
        (
            step(
                T0,
                mozilla(
                    **{
                        advisory_file_url("mfsa2026-118"): text(
                            advisory_text("mfsa2026-118") + "extra: 2026-02-30\n"
                        )
                    }
                ),
            ),
        ),
    ),
    (
        "advisory-with-bad-binary-integer",
        (
            step(
                T0,
                mozilla(
                    **{
                        advisory_file_url("mfsa2026-118"): text(
                            advisory_text("mfsa2026-118") + "extra: 0b_\n"
                        )
                    }
                ),
            ),
        ),
    ),
    (
        "announced-as-timestamp-is-compared",
        (
            step(
                T0,
                mozilla(
                    **{
                        LISTING_2026: listing("mfsa2026-67", "mfsa2026-120"),
                        advisory_file_url("mfsa2026-120"): text(
                            advisory_text("mfsa2026-120").replace(
                                "announced: October 27, 2026",
                                "announced: 2026-10-27 10:00:00",
                            )
                        ),
                    }
                ),
            ),
        ),
    ),
    (
        "announced-as-date",
        (
            step(
                T0,
                mozilla(
                    **{
                        LISTING_2026: listing("mfsa2026-67", "mfsa2026-120"),
                        advisory_file_url("mfsa2026-120"): text(
                            advisory_text("mfsa2026-120").replace(
                                "announced: October 27, 2026", "announced: 2026-10-27"
                            )
                        ),
                    }
                ),
            ),
        ),
    ),
    (
        "announced-unreadable-keeps-scanning",
        (
            step(
                T0,
                mozilla(
                    **{
                        LISTING_2026: listing(
                            "mfsa2026-01", "mfsa2026-67", "mfsa2026-120"
                        ),
                        advisory_file_url("mfsa2026-120"): text(
                            advisory_text("mfsa2026-120").replace(
                                "announced: October 27, 2026", "announced: soon"
                            )
                        ),
                        advisory_file_url("mfsa2026-67"): text(
                            advisory_text("mfsa2026-67").replace(
                                "announced: July 14, 2026", "announced: [x]"
                            )
                        ),
                        advisory_file_url("mfsa2026-01"): advisory_fixture(
                            "mfsa2026-120"
                        ),
                    }
                ),
            ),
        ),
    ),
    (
        "summary-description-reports-exploitation",
        (
            step(
                T0,
                mozilla(
                    **{
                        advisory_file_url("mfsa2026-118"): text(
                            advisory_text("mfsa2026-118").replace(
                                "description: |\n",
                                "description: |\n  Exploited in the wild.\n",
                                1,
                            )
                        )
                    }
                ),
            ),
        ),
    ),
    (
        "category-unhashable",
        (step(T0, mozilla(**{PRODUCT_DETAILS_URL: one_release("2026-10-27", [])})),),
    ),
    (
        "category-unhashable-esr-key",
        (
            step(
                T0,
                mozilla(
                    **{
                        PRODUCT_DETAILS_URL: text(
                            json.dumps(
                                {
                                    "releases": {
                                        "firefox-159.0esr": {
                                            "version": "159.0",
                                            "date": "2026-10-27",
                                            "category": [],
                                        }
                                    }
                                }
                            )
                        )
                    }
                ),
            ),
        ),
    ),
    (
        "release-on-the-last-date",
        (step(T0, mozilla(**{PRODUCT_DETAILS_URL: one_release("9999-12-31")})),),
    ),
    (
        "release-on-the-first-date",
        (step(T0, mozilla(**{PRODUCT_DETAILS_URL: one_release("0001-01-01")})),),
    ),
    (
        "release-on-new-years-eve",
        (
            step(
                "2027-01-01T06:00:00+00:00",
                {
                    PRODUCT_DETAILS_URL: one_release("2026-12-31"),
                    ADVISORY_LISTING_URL.format(year=2027): listing("mfsa2027-01"),
                    advisory_file_url("mfsa2027-01"): advisory_fixture("mfsa2026-118"),
                },
            ),
        ),
    ),
    (
        "release-in-the-future",
        (step(T0, mozilla(**{PRODUCT_DETAILS_URL: one_release("2027-03-01")})),),
    ),
    (
        "product-details-not-json",
        (step(T0, mozilla(**{PRODUCT_DETAILS_URL: text("<html>")})),),
    ),
    (
        "product-details-without-line-releases",
        (step(T0, mozilla(**{PRODUCT_DETAILS_URL: text('{"releases": {}}')})),),
    ),
    (
        "previous-state-with-offsets-and-failure",
        (
            step(
                T0,
                {},
                previous=text(
                    state_json(
                        watched_json("159.0.0", "20261027"),
                        watched_json("158.0", "2026-W42-2", "unknown"),
                        watched_json("158.0", "2026-10-13"),
                        checked_at="2026-10-28T05:30:00.5+05:30",
                        releases_failed_at="2026-10-27T00:00:00Z",
                    )
                ),
            ),
        ),
    ),
    (
        "previous-state-with-bad-advisory-name",
        (
            step(
                T0,
                mozilla(),
                previous=text(
                    state_json(watched_json("159.0", "2026-10-27", advisory="mfsa-x"))
                ),
            ),
        ),
    ),
    (
        "previous-state-other-format",
        (step(T0, mozilla(), previous=text('{"format": 2}')),),
    ),
    (
        "previous-state-corrupt",
        (step(T0, mozilla(), previous=text("{")),),
    ),
    (
        "previous-state-oversized",
        (
            step(
                T0,
                mozilla(),
                previous=fill(
                    state_json(watched_json("159.0", "2026-10-27"))[:-1] + ', "pad": "',
                    1 << 20,
                    '"}',
                ),
            ),
        ),
    ),
    (
        "previous-state-huge-integer",
        (
            step(
                T0,
                mozilla(),
                previous=text('{"format": 1, "x": 1' + "0" * 4300 + "}"),
            ),
        ),
    ),
    (
        "previous-exploited-is-kept-without-lookup",
        (
            step(
                T0,
                mozilla(),
                previous=text(
                    state_json(
                        watched_json(
                            "159.0", "2026-10-27", "exploited", exploited=("CVE-1",)
                        ),
                        watched_json("158.0.1", "2026-10-20", "unknown"),
                    )
                ),
            ),
        ),
    ),
    (
        "previous-advisory-that-no-longer-fixes",
        (
            step(
                T0,
                mozilla(),
                previous=text(
                    state_json(
                        watched_json("159.0", "2026-10-27", advisory="mfsa2026-120")
                    )
                ),
            ),
        ),
    ),
    (
        "known-advisory-fails",
        (
            step(
                T0,
                mozilla(**{advisory_file_url("mfsa2026-120"): status(500)}),
                previous=text(
                    state_json(
                        watched_json("159.0", "2026-10-27", advisory="mfsa2026-120")
                    )
                ),
            ),
        ),
    ),
    (
        "microsecond-clock",
        (step("2026-10-28T12:00:00.123456+00:00", mozilla()),),
    ),
    (
        "release-line-environment",
        (step(T0, mozilla(), line="ESR"),),
    ),
)

ENTRY_CASES: tuple[tuple[tuple[str, ...], dict[str, str]], ...] = (
    (("--help",), {"BETAKE_DATA_DIR": "data"}),
    ((), {}),
    ((), {"BETAKE_DATA_DIR": ""}),
    ((), {"BETAKE_DATA_DIR": "data", "BETAKE_FIREFOX_RELEASE_LINE": "nightly"}),
    ((), {"BETAKE_DATA_DIR": "data", "BETAKE_FIREFOX_RELEASE_LINE": "Rapid"}),
)


class Frozen(datetime):
    moment: datetime = NOW

    @classmethod
    def now(cls, tz: object = None) -> Frozen:
        moment = cls.moment
        return cls(
            moment.year,
            moment.month,
            moment.day,
            moment.hour,
            moment.minute,
            moment.second,
            moment.microsecond,
            moment.tzinfo,
        )


class Recorder:
    def __init__(self, responses: Mapping[str, Body]) -> None:
        self.responses = responses
        self.requests: list[str] = []

    def __call__(self, url: str) -> bytes:
        self.requests.append(url)
        response = self.responses.get(url, status(404))
        if "status" in response:
            raise FetchError(url, cast("int", response["status"]))
        return body_bytes(response)


@contextmanager
def offline() -> Iterator[None]:
    with mock.patch(
        "urllib.request.OpenerDirector.open",
        side_effect=AssertionError("vectors stay offline"),
    ):
        yield


def run_entry(
    argv: Sequence[str], environ: Mapping[str, str], fetch: Callable[[str], bytes]
) -> dict[str, object]:
    out = io.StringIO()
    err = io.StringIO()
    try:
        with (
            mock.patch.object(security_watch, "fetch_public", fetch),
            mock.patch.object(security_watch, "datetime", Frozen),
            mock.patch("sys.stdout", out),
            mock.patch("sys.stderr", err),
        ):
            code = security_watch.main(list(argv), environ)
    except PYTHON_CRASHES as error:
        return {
            **failure(error),
            "exit": UNCAUGHT_EXCEPTION_STATUS,
            "stdout": out.getvalue(),
            "stderr_names_crash": True,
        }
    return {"exit": code, "stdout": out.getvalue(), "stderr": err.getvalue()}


def watch_scenario(steps: Sequence[Step]) -> list[dict[str, object]]:
    outcomes: list[dict[str, object]] = []
    with tempfile.TemporaryDirectory() as directory:
        data_dir = Path(directory) / "data"
        path = watch_state_path(data_dir)
        for current in steps:
            previous = current.get("previous")
            if previous is not None:
                data_dir.mkdir(mode=0o700, exist_ok=True)
                path.write_bytes(body_bytes(cast("Body", previous)))
            environ = {"BETAKE_DATA_DIR": str(data_dir)}
            line = current.get("line")
            if isinstance(line, str):
                environ["BETAKE_FIREFOX_RELEASE_LINE"] = line
            Frozen.moment = datetime.fromisoformat(cast("str", current["now"]))
            recorder = Recorder(cast("Mapping[str, Body]", current["responses"]))
            outcome = run_entry((), environ, recorder)
            outcome["requests"] = recorder.requests
            outcome["state"] = (
                path.read_text(encoding="utf-8") if path.exists() else None
            )
            outcomes.append(outcome)
    return outcomes


def version_vector(source: str) -> dict[str, object]:
    try:
        version = FirefoxVersion.parse(source)
    except ValueError:
        return {"text": source, "version": None}
    return {"text": source, "version": str(version)}


def frame_depth() -> int:
    frame = sys._getframe(1)
    depth = 0
    while frame is not None:
        depth += 1
        frame = frame.f_back
    return depth


def at_watch_depth(name: str, source: str) -> Advisory:
    outcome: list[Advisory | BaseException] = []

    def descend() -> None:
        if frame_depth() < PARSE_ADVISORY_FRAME - 1:
            descend()
            return
        try:
            outcome.append(parse_advisory(name, source))
        except PYTHON_CRASHES as error:
            outcome.append(error)

    thread = threading.Thread(target=descend)
    thread.start()
    thread.join()
    [result] = outcome
    if isinstance(result, BaseException):
        raise result
    return result


def advisory_vector(case: Mapping[str, object]) -> dict[str, object]:
    name = cast("str", case["name"])
    source = cast("Body", case["source"])
    try:
        parsed = at_watch_depth(name, body_bytes(source).decode("utf-8"))
    except PYTHON_CRASHES as error:
        if type(error).__name__ == "AdvisoryError":
            return {**case, "refused": True}
        return {**case, **failure(error)}
    announced: object
    if parsed.announced is None:
        announced = None
    elif isinstance(parsed.announced, datetime):
        announced = {"timestamp": parsed.announced.isoformat()}
    else:
        announced = {"date": parsed.announced.isoformat()}
    return {
        **case,
        "announced": announced,
        "fixed_in": list(parsed.fixed_in),
        "exploited": list(parsed.exploited),
    }


def product_details_vector(document: Body, since: str) -> dict[str, object]:
    found: dict[str, object] = {"document": document, "since": since}
    for line in ReleaseLine:
        try:
            releases = line_releases(
                json.loads(body_bytes(document)), line, since=date.fromisoformat(since)
            )
        except ValueError:
            found[line.value] = {"refused": True}
        except PYTHON_CRASHES as error:
            found[line.value] = failure(error)
        else:
            found[line.value] = [
                [str(release.version), release.published_on.isoformat()]
                for release in releases
            ]
    return found


def branch_vector(
    line: ReleaseLine, running: str, releases: Sequence[tuple[str, str]]
) -> dict[str, object]:
    branch = running_branch(
        line,
        FirefoxVersion.parse(running),
        (released(version, published) for version, published in releases),
    )
    return {
        "line": line.value,
        "running": running,
        "releases": [list(release) for release in releases],
        "newest": None if branch.newest is None else str(branch.newest),
        "ahead": [str(version) for version in sorted(branch.ahead)],
    }


def hold_vector(payload: Body) -> dict[str, object]:
    found: dict[str, object] = {"payload": payload}
    try:
        state = parse_watch_state(body_bytes(payload))
    except ValueError as error:
        if type(error).__name__ == "WatchStateError":
            found["refused"] = True
        else:
            found.update(failure(error))
        return found
    found["rewritten"] = json.dumps(state.to_json(), indent=2, sort_keys=True) + "\n"
    return found


def standing_vector(standing: SecurityStanding) -> dict[str, object]:
    warning = standing.warning() if standing.warning_active else None
    return {"status": standing.status(), "warning": warning}


def evaluation_vector(
    line: str, running: str, state: str | None, now: str, current: bool
) -> dict[str, object]:
    standing = evaluate(
        ReleaseLine(line),
        FirefoxVersion.parse(running),
        None if state is None else parse_watch_state(state.encode()),
        datetime.fromisoformat(now),
        state_current=current,
    )
    return {
        "line": line,
        "running": running,
        "state": state,
        "now": now,
        "state_current": current,
        **standing_vector(standing),
    }


def hold_sequence_vector(
    running: str, steps: Sequence[tuple[str, str | None, str]]
) -> dict[str, object]:
    outcomes: list[dict[str, object]] = []
    with tempfile.TemporaryDirectory() as directory:
        path = watch_state_path(Path(directory))
        hold = SecurityHold(path, running, ReleaseLine.RAPID)
        for action, payload, now in steps:
            if action == "replace":
                temporary = path.with_name("next")
                temporary.write_text(cast("str", payload), encoding="utf-8")
                temporary.replace(path)
            elif action == "write":
                path.write_text(cast("str", payload), encoding="utf-8")
            elif action == "remove":
                path.unlink()
            elif action == "directory":
                path.mkdir()
            outcomes.append(
                {
                    "action": action,
                    "payload": payload,
                    "now": now,
                    **standing_vector(hold.standing(datetime.fromisoformat(now))),
                }
            )
    return {"running": running, "steps": outcomes}


def vectors() -> dict[str, object]:
    with offline():
        return {
            "versions": [version_vector(source) for source in VERSION_TEXTS],
            "version_order": [
                str(version)
                for version in sorted(
                    {
                        FirefoxVersion.parse(source)
                        for source in VERSION_TEXTS
                        if version_vector(source)["version"] is not None
                    }
                )
            ],
            "statements": [
                {"text": statement, "exploited": reports_exploitation(statement)}
                for statement in STATEMENTS
            ],
            "advisories": [advisory_vector(case) for case in ADVISORY_CASES],
            "fixes": [
                {
                    "advisory": name,
                    "line": line.value,
                    "version": version,
                    "fixes": parse_advisory(name, advisory_text(name)).fixes(
                        line, FirefoxVersion.parse(version)
                    ),
                }
                for name, line, version in FIXES_CASES
            ],
            "fixed_in": fixes_entry_cases(),
            "advisory_urls": [
                {"listing_2026": LISTING_2026},
                {"name": "mfsa2024-51", "url": advisory_file_url("mfsa2024-51")},
                {"product_details": PRODUCT_DETAILS_URL},
            ],
            "product_details": [
                product_details_vector(document, since)
                for document, since in PRODUCT_DETAILS_CASES
            ],
            "branches": [
                branch_vector(line, running, releases)
                for line, running, releases in BRANCH_CASES
            ],
            "hold_files": [hold_vector(payload) for payload in HOLD_PAYLOADS],
            "evaluations": [evaluation_vector(*case) for case in EVALUATION_CASES],
            "hold_sequences": [
                hold_sequence_vector(running, steps)
                for running, steps in HOLD_SEQUENCES
            ],
            "watches": [
                {"name": name, "steps": list(steps), "outcomes": watch_scenario(steps)}
                for name, steps in WATCH_SCENARIOS
            ],
            "entry": [
                {
                    "argv": list(argv),
                    "env": environ,
                    **run_entry(argv, environ, Recorder({})),
                }
                for argv, environ in ENTRY_CASES
            ],
        }


def rendered() -> str:
    return json.dumps(vectors(), indent=1, ensure_ascii=True) + "\n"


class SecurityWatchVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_watch_produces(self) -> None:
        current = rendered()
        if os.environ.get(WRITE_VARIABLE) == "1":
            VECTORS_PATH.parent.mkdir(exist_ok=True)
            VECTORS_PATH.write_text(current, encoding="utf-8")
        self.assertEqual(
            current,
            VECTORS_PATH.read_text(encoding="utf-8"),
            f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
            "unittest tests.test_security_watch_vectors",
        )

    def test_the_rust_tables_are_what_this_python_holds(self) -> None:
        current = rendered_tables()
        if os.environ.get(WRITE_VARIABLE) == "1":
            TABLES_PATH.write_text(current, encoding="utf-8")
        self.assertEqual(
            current,
            TABLES_PATH.read_text(encoding="utf-8"),
            f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
            "unittest tests.test_security_watch_vectors",
        )

    def test_advisories_are_parsed_at_the_frame_depth_of_the_watch(self) -> None:
        depths: list[int] = []

        def parse(name: str, source: str) -> Advisory:
            frame = sys._getframe(1)
            depth = 1
            while (
                frame is not None and frame.f_code is not security_watch.main.__code__
            ):
                frame = frame.f_back
                depth += 1
            depths.append(depth)
            return parse_advisory(name, source)

        releases = {
            "firefox-200.0": {
                "category": "major",
                "version": "200.0",
                "date": "2026-10-27",
            }
        }
        responses = {
            PRODUCT_DETAILS_URL: text(json.dumps({"releases": releases})),
            ADVISORY_LISTING_URL.format(year=2026): text(
                json.dumps([{"name": "mfsa2026-99.yml"}])
            ),
            advisory_file_url("mfsa2026-99"): text(NESTING_HEAD),
        }
        with (
            tempfile.TemporaryDirectory() as directory,
            mock.patch.object(security_watch, "parse_advisory", parse),
        ):
            outcome = run_entry([], {"BETAKE_DATA_DIR": directory}, Recorder(responses))
        self.assertEqual(0, outcome.get("exit"), outcome)
        self.assertEqual([PARSE_ADVISORY_FRAME - CONSOLE_SCRIPT_MAIN_FRAME], depths)

    def test_the_installed_watch_crashes_as_recorded(self) -> None:
        recorded = json.loads(VECTORS_PATH.read_text(encoding="utf-8"))
        [scenario] = [
            watch
            for watch in cast("list[dict[str, object]]", recorded["watches"])
            if watch["name"] == PROCESS_CRASH_SCENARIO
        ]
        [current] = cast("list[dict[str, object]]", scenario["steps"])
        [expected] = cast("list[dict[str, object]]", scenario["outcomes"])
        with tempfile.TemporaryDirectory() as directory:
            data_dir = Path(directory) / "data"
            data_dir.mkdir(mode=0o700)
            watch_state_path(data_dir).write_bytes(
                body_bytes(cast("Body", current["previous"]))
            )
            completed = subprocess.run(
                [Path(sys.executable).with_name("betake-security-watch")],
                env={
                    "BETAKE_DATA_DIR": str(data_dir),
                    "https_proxy": UNREACHABLE_PROXY,
                },
                capture_output=True,
                text=True,
                check=False,
                timeout=60,
            )
        self.assertEqual(expected["exit"], completed.returncode, completed.stderr)
        self.assertEqual(expected["stdout"], completed.stdout)
        self.assertEqual(
            expected["crash"],
            completed.stderr.splitlines()[-1].partition(":")[0],
            completed.stderr,
        )

    def test_every_outcome_kind_is_covered(self) -> None:
        recorded = vectors()
        advisories = cast("list[dict[str, object]]", recorded["advisories"])
        watches = cast("list[dict[str, object]]", recorded["watches"])
        outcomes = [
            outcome
            for watch in watches
            for outcome in cast("list[dict[str, object]]", watch["outcomes"])
        ]
        self.assertTrue(any(case.get("refused") for case in advisories))
        self.assertTrue(any("crash" in case for case in advisories))
        self.assertTrue(any(case.get("exploited") for case in advisories))
        self.assertEqual(
            {0, 1, 2},
            {outcome["exit"] for outcome in outcomes if "exit" in outcome},
        )
        self.assertEqual(
            {"AdvisoryError", "OverflowError", "TypeError", "ValueError"},
            {outcome["crash"] for outcome in outcomes if "crash" in outcome},
        )


if __name__ == "__main__":
    unittest.main()
