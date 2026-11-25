from __future__ import annotations

import asyncio
import base64
import json
import mimetypes
import os
import struct
import unicodedata
import unittest
from collections.abc import Callable, Iterable, Sequence
from pathlib import Path
from typing import cast
from urllib.parse import (
    parse_qs,
    quote_plus,
    unquote,
    unquote_to_bytes,
    urljoin,
    urlparse,
)

from betake.capture_store import ARTIFACT_NAME
from betake.cli import _told_apart
from betake.downloads import DOWNLOAD_MAX_BYTES, download_name, download_type
from betake.driver import (
    PAGE_ORIGIN,
    DriverBox,
    DriverGeometry,
    DriverMediaBody,
    DriverPlacement,
    DriverPoint,
    DriverShownFile,
    MediaKind,
    SemanticDriver,
)
from betake.page_media import (
    data_url_body,
    is_storable,
    largest_source,
    media_file,
    parse_srcset,
)
from betake.protocol import encode_frame
from betake.recent_pages import LoadedPage, RecentPages
from betake.reference import dismissed_notice, modal_notice
from betake.registry import SEARCH_ENGINES
from betake.search_results import decode_result_url, parse_results, search_url
from betake.shown_documents import document_file, is_page_type, shown_file_entry
from betake.told_apart import clip_words, page_look_scale, tell_apart

ROOT = Path(__file__).resolve().parents[1]
VECTORS_DIRECTORY = ROOT / "fixtures" / "core" / "wording"
TABLES_PATH = ROOT / "crates" / "betake-core" / "src" / "python" / "tables.rs"
WRITE_VARIABLE = "BETAKE_WRITE_WORDING_VECTORS"
UNICODE_END = 0x110000
SURROGATES = range(0xD800, 0xE000)
CAPITAL_SIGMA = 0x3A3
CAPITAL_I_WITH_DOT = 0x130
ENTRIES_PER_LINE = 6

type Json = object


def characters() -> Iterable[int]:
    return (point for point in range(UNICODE_END) if point not in SURROGATES)


def ranges(points: Iterable[int]) -> list[tuple[int, int]]:
    spans: list[list[int]] = []
    for point in points:
        if spans and spans[-1][1] == point - 1:
            spans[-1][1] = point
        else:
            spans.append([point, point])
    return [(start, end) for start, end in spans]


def is_cased(point: int) -> bool:
    character = chr(point)
    return (
        character.islower()
        or character.isupper()
        or unicodedata.category(character) == "Lt"
    )


def is_case_ignorable(point: int, cased: bool) -> bool:
    character = chr(point)
    if cased:
        return ("AΣ" + character).lower()[1] == "ς"
    return ("A" + character + "Σ").lower()[-1] == "ς"


def lower_runs() -> list[tuple[int, int, int, int]]:
    runs: list[list[int]] = []
    for point in characters():
        if point in (CAPITAL_SIGMA, CAPITAL_I_WITH_DOT):
            continue
        lowered = chr(point).lower()
        if lowered == chr(point):
            continue
        assert len(lowered) == 1, hex(point)
        delta = ord(lowered) - point
        if runs:
            _, end, stride, previous = runs[-1]
            step = point - end
            if previous == delta and step in (1, 2) and stride in (0, step):
                runs[-1][1:3] = [point, step]
                continue
        runs.append([point, point, 0, delta])
    return [(start, end, stride or 1, delta) for start, end, stride, delta in runs]


def ascii_fold(text: str) -> str:
    return unicodedata.normalize("NFKD", text).encode("ascii", "ignore").decode()


def fold_runs() -> list[tuple[int, int, str]]:
    runs: list[tuple[int, int, str]] = []
    for point in characters():
        folded = ascii_fold(chr(point)) if point >= 0x80 else ""
        if not folded:
            continue
        if runs:
            start, end, first = runs[-1]
            if (
                point == end + 1
                and len(first) == len(folded) == 1
                and ord(folded) == ord(first) + (point - start)
            ):
                runs[-1] = (start, point, first)
                continue
        runs.append((point, point, folded))
    return runs


def decimal_zeros() -> list[int]:
    zeros = [
        point
        for point in characters()
        if chr(point).isdecimal() and unicodedata.decimal(chr(point)) == 0
    ]
    for zero in zeros:
        assert all(
            unicodedata.decimal(chr(zero + value)) == value for value in range(10)
        ), hex(zero)
    assert sum(chr(point).isdecimal() for point in characters()) == 10 * len(zeros)
    return zeros


def rust_text(text: str) -> str:
    escaped = "".join(
        f"\\{character}"
        if character in '"\\'
        else character
        if " " <= character <= "~"
        else f"\\u{{{ord(character):x}}}"
        for character in text
    )
    return f'"{escaped}"'


def rust_entry(entry: object) -> str:
    if isinstance(entry, tuple):
        return "(" + ", ".join(rust_entry(item) for item in entry) + ")"
    if isinstance(entry, str):
        return rust_text(entry)
    assert isinstance(entry, int)
    return f"0x{entry:X}" if entry >= 0 else str(entry)


def rust_table(name: str, kind: str, entries: Sequence[object]) -> str:
    lines = [f"pub(super) const {name}: &[{kind}] = &["]
    for start in range(0, len(entries), ENTRIES_PER_LINE):
        chunk = entries[start : start + ENTRIES_PER_LINE]
        lines.append("    " + ", ".join(rust_entry(entry) for entry in chunk) + ",")
    lines.append("];")
    return "\n".join(lines)


def unicode_tables() -> list[str]:
    cased = [point for point in characters() if is_cased(point)]
    cased_set = set(cased)
    return [
        rust_table(
            "SPACE", "u32", [point for point in characters() if chr(point).isspace()]
        ),
        rust_table("LOWER", "(u32, u32, u32, i32)", lower_runs()),
        rust_table("CASED", "(u32, u32)", ranges(cased)),
        rust_table(
            "CASE_IGNORABLE",
            "(u32, u32)",
            ranges(
                point
                for point in characters()
                if point != CAPITAL_SIGMA
                and is_case_ignorable(point, point in cased_set)
            ),
        ),
        rust_table(
            "NOT_PRINTABLE",
            "(u32, u32)",
            ranges(
                point for point in range(UNICODE_END) if not chr(point).isprintable()
            ),
        ),
        rust_table("DECIMAL_ZEROS", "u32", decimal_zeros()),
        rust_table("ASCII_FOLD", "(u32, u32, &str)", fold_runs()),
    ]


def system_mime_types() -> mimetypes.MimeTypes:
    types = mimetypes.MimeTypes()
    for path in mimetypes.knownfiles:
        if os.path.isfile(path):
            types.read(path)
    return types


def first_extensions(types: mimetypes.MimeTypes) -> list[tuple[str, str]]:
    common, strict = types.types_map_inv
    return sorted(
        (media_type, (strict.get(media_type) or common[media_type])[0])
        for media_type in {*strict, *common}
        if media_type == media_type.lower()
    )


def sorted_pairs(mapping: dict[str, str]) -> list[tuple[str, str]]:
    return sorted(mapping.items(), key=lambda item: item[0].encode())


def mime_tables() -> list[str]:
    own = mimetypes.MimeTypes()
    common, strict = own.types_map
    pair = "(&str, &str)"
    return [
        rust_table("MIME_TYPES", pair, sorted_pairs(strict)),
        rust_table("MIME_COMMON_TYPES", pair, sorted_pairs(common)),
        rust_table("MIME_SUFFIXES", pair, sorted_pairs(own.suffix_map)),
        rust_table("MIME_ENCODINGS", pair, sorted_pairs(own.encodings_map)),
        rust_table("MIME_EXTENSIONS", pair, first_extensions(system_mime_types())),
    ]


def rendered_tables() -> str:
    sections = [*unicode_tables(), *mime_tables()]
    header = "// @generated by tests/test_wording_vectors.py"
    return "\n\n".join([header, *sections]) + "\n"


def outcome(produce: Callable[[], Json]) -> Json:
    try:
        return {"value": produce()}
    except Exception as error:  # noqa: BLE001
        return {"error": type(error).__name__}


SPLIT_TEXTS = (
    "",
    "  Many\n  spaces\t here ",
    "a\x1cb\x1dc\x1ed\x1ff",
    "a\x85b\xa0c d\u200be　f᠎g",
    " line para\x0bvt\x0cff",
    "no-space",
)
LOWER_TEXTS = (
    "Text/CSV; charset=UTF-8",
    "IMAGE/KTX",
    "İSTANBUL",
    "ΟΔΟΣ",
    "ΟΔΟΣ.",
    "Σ",
    "AΣ",
    "AΣB",
    "AͅΣ",
    "AΣͅ",
    "AΣͅB",
    "'Σ'",
    "A'Σ'B",
    "ẞⰯ\U00010400\U0001e900",
    "ꟊꟋꟌ\U00010d50",
)
JSON_STRING_TEXTS = (
    "Sign up",
    'say "hi"\\now',
    "\x00\x01\x1f\x7f\b\f\n\r\t",
    "é \U0001f600",
)


def text_vectors() -> dict[str, Json]:
    return {
        "space": [point for point in characters() if chr(point).isspace()],
        "split": [[text, text.split()] for text in SPLIT_TEXTS],
        "strip": [[text, text.strip()] for text in SPLIT_TEXTS],
        "lower_each": [
            [point, chr(point).lower()]
            for point in characters()
            if chr(point).lower() != chr(point)
        ],
        "lower": [[text, text.lower()] for text in LOWER_TEXTS],
        "ascii_fold_each": [
            [point, ascii_fold(chr(point))]
            for point in characters()
            if point >= 0x80 and ascii_fold(chr(point))
        ],
        "decimal_each": [
            [point, unicodedata.decimal(chr(point))]
            for point in characters()
            if chr(point).isdecimal()
        ],
        "not_printable": ranges(
            point for point in range(UNICODE_END) if not chr(point).isprintable()
        ),
        "json_string": [
            [text, json.dumps(text, ensure_ascii=False)] for text in JSON_STRING_TEXTS
        ],
    }


URLS = (
    "https://journal.test/papers/tidewater.pdf?x=1#top",
    "HTTPS://User:Pw@Example.COM:8443/a;b/c;d?q=1&r=2#f",
    "  \x00https://a.test/x",
    "ht\ttp://a.\rtest/\nx",
    "http://[::1]:80/",
    "http://[fe80::822a:a8ff:fe49:470c%tESt]:1234/keys",
    "http://[::ffff:192.0.2.1]/",
    "http://[1:2:3:4:5:6:7:8]/",
    "http://[1:2:3:4:5:6:7:8:9]/",
    "http://[1::2::3]/",
    "http://[::]/",
    "http://[:1]/",
    "http://[1:]/",
    "http://[12345::]/",
    "http://[::1.2.3.04]/",
    "http://[192.0.2.1]/",
    "http://[v1.fe]/",
    "http://[v1.]/",
    "http://[vz.1]/",
    "http://[bad",
    "http://bad]/",
    "http://x[::1]/",
    "http://[::1]x/",
    "http://user@[::1]@host/",
    "http://[::1%]/",
    "http://[::1%a%b]/",
    "http://[0000:0000:0000:0000:0000:0000:0000:0000:]/",
    "http://exa\u2100mple.com/",
    "http://exa\uff0fmple.com/",
    "http://bücher.example/",
    "http://\u212aelvin.example/",
    "http://İ.example/",
    "javascript:void(0)",
    "mailto:a@example.org",
    "1http://a.test/",
    "a+b-c.d:rest",
    "//cdn.test/a.png",
    "data:image/png;base64,iVBORw==",
    "path/only;p?q#f",
    "",
    "http:",
    "http://",
)
JOINS = (
    ("https://shop.test/gallery/", "photo.jpg"),
    ("https://shop.test/gallery/index.html", "../a/./b/../c.png"),
    ("https://shop.test/gallery/", "/abs/./x/../y"),
    ("https://shop.test/a/b", "../../../../c"),
    ("https://shop.test/a/b", "."),
    ("https://shop.test/a/b", ".."),
    ("https://shop.test/a/b?q=1", ""),
    ("https://shop.test/a/b?q=1", "#frag"),
    ("https://shop.test/a/b?q=1", "?r=2"),
    ("https://shop.test/a//b/", "c//d"),
    ("https://shop.test/a;p", ";q"),
    ("https://shop.test/", "https://img.test/a@3x.png"),
    ("https://shop.test/", "//cdn.test/x.png"),
    ("https://shop.test/", "blob:x"),
    ("https://shop.test/", "data:image/png,abc"),
    ("https://shop.test/", "HTTPS:rel"),
    ("", "x.png"),
    ("https://shop.test/", "http://[bad/x.png"),
    ("http://[bad/", "x.png"),
    ("mailto:a@b", "c"),
)
UNQUOTED = (
    "plain",
    "a%20b%2",
    "%E2%82%AC%e2%82%ac",
    "%C3%A9é%C3",
    "%F0%80%80%ED%A0%80%C0%AF%FF",
    "%%41%4",
    "a+b%2Bc",
)
QUERIES = (
    "uddg=https%3A%2F%2Fexample.org%2Fdocs%3Fa%3D1%26b%3D2&rut=9",
    "!&&p=abc&u=a1aHR0cHM6Ly9leGFtcGxlLm9yZw&ntb=1",
    "a=1&a=2&b=&=x&c&d=%ZZ+y",
    "",
    "&&",
)
QUOTED = ("c++ & rust", "x", "", "a/b?c=d", "é 中 ~_.-", "  ")


def split_parts(url: str) -> Json:
    parts = urlparse(url)
    return [*parts, parts.hostname]


def url_vectors() -> dict[str, Json]:
    return {
        "urlparse": [[url, outcome(lambda url=url: split_parts(url))] for url in URLS],
        "urljoin": [
            [base, url, outcome(lambda base=base, url=url: urljoin(base, url))]
            for base, url in JOINS
        ],
        "unquote": [[text, unquote(text)] for text in UNQUOTED],
        "unquote_to_bytes": [[text, unquote_to_bytes(text).hex()] for text in UNQUOTED],
        "parse_qs": [[query, list(parse_qs(query).items())] for query in QUERIES],
        "quote_plus": [[text, quote_plus(text)] for text in QUOTED],
    }


ENCODED = (
    "",
    "iVBORw==",
    "iVBORw",
    "iVBORw=",
    "aHR0cHM6Ly9leGFtcGxlLm9yZw",
    "a-_b",
    "a+/b",
    "ab=c=",
    "a=b=",
    "abc=d",
    "ab==cd",
    "ab=*=",
    "abc=*",
    "a",
    "abcde",
    "abcdef",
    "***",
    "***=",
    "=abc",
    "ab\ncd\t==",
    "YWJj\u00e9",
    "\u00e9",
)


def decoded(decode: Callable[[str], bytes], text: str) -> Json:
    try:
        return {"value": decode(text).hex()}
    except Exception as error:  # noqa: BLE001
        return {"error": type(error).__name__, "reason": str(error).split(":")[0]}


def base64_vectors() -> dict[str, Json]:
    return {
        "b64decode": [
            [text, decoded(lambda text: base64.b64decode(text, validate=False), text)]
            for text in ENCODED
        ],
        "urlsafe_b64decode": [
            [text, decoded(base64.urlsafe_b64decode, text)] for text in ENCODED
        ],
    }


FILE_NAMES = (
    "a.pdf",
    "a.PDF",
    "x.tar.gz",
    "x.tgz",
    "x.TGZ",
    "x.svgz",
    "x.tar.Z",
    "x.tar.z",
    "x.gz",
    "a.bin",
    "download",
    ".bashrc",
    "..pdf",
    "a..pdf",
    "a.b.c",
    "a.",
    "x.webp",
    "x.jpg",
    "x.mid",
    "x.xlb",
    "dir.d/name",
)
MEDIA_TYPES = (
    "application/pdf",
    "Application/PDF",
    "audio/midi",
    "image/webp",
    "image/jpeg",
    "image/\u212atx",
    "application/octet-stream",
    "application/vnd.ms-excel.addin.macroenabled.12",
    "text/plain",
    "not a type",
    "",
)


def mime_vectors() -> dict[str, Json]:
    own = mimetypes.MimeTypes()
    extensions = sorted({*own.types_map[True], *own.types_map[False]})
    names = [*FILE_NAMES, *(f"a{extension}" for extension in extensions)]
    known = [media_type for media_type, _ in first_extensions(system_mime_types())]
    return {
        "guess_file_type": [
            [name, own.guess_type(name, strict=False)[0]] for name in names
        ],
        "guess_extension": [
            [media_type, mimetypes.guess_extension(media_type, strict=False)]
            for media_type in [*MEDIA_TYPES, *known]
        ],
    }


SUGGESTED_NAMES = (
    "statement-2026-03.csv",
    "Rechnung März 2026.pdf",
    "../../.ssh/authorized_keys",
    "C:\\Users\\me\\report.xlsx",
    ".bashrc",
    "a\x00b;rm -rf $HOME.txt",
    "報告.pdf",
    "notes.-txt-",
    "",
    "...",
    "///",
    "報告",
    "-_-",
    "x" * 300 + ".tar.gz",
    "y" * 300,
    "a" * 99 + "-" + "b" * 50 + ".",
    "-" * 200 + "z",
    "é" * 300,
    "e\u0301te\u0301.txt",
    "ﬁle.pdf",
    "ｆｉｌｅ．ｐｄｆ",
    "\u2100.txt",
    "a\uff0fb.txt",
    "invoice\u202efdp.exe",
    "..",
    ".",
    "a/..",
    "a/.",
    "CON",
    "nul.txt",
    "-rf.txt",
    "%2e%2e%2fpasswd",
    "a.abcdefghijklmnop",
    "a.abcdefghijklmnopq",
    "a.b.c.d",
    "name.",
    "name..",
    ".hidden.",
    "  spaced name  .pdf  ",
    "tab\tname\n.txt",
    "\U0001f600.png",
    "Ⅻ.txt",
    "x" * 98 + ".a",
    "x" * 99 + ".a",
    "x" * 83 + "." + "e" * 16,
    "x" * 120 + "." + "-" * 3 + "e",
    "ß.txt",
)
DECLARED_TYPES = (
    ("Text/CSV; charset=utf-8", "a.bin"),
    (None, "a.pdf"),
    ("", "a.pdf"),
    ("application/octet-stream", "a.pdf"),
    ("not a type", "a.pdf"),
    (None, "download"),
    ("  image/SVG+xml ;x", "a.bin"),
    ("image/\u212atx", "a.bin"),
    ("İmage/png", "a.png"),
    ("a" * 64 + "/b", "a.bin"),
    ("a" * 65 + "/b", "a.bin"),
    ("a/" + "b" * 127, "a.bin"),
    ("a/" + "b" * 128, "a.bin"),
    ("-a/b", "a.bin"),
    ("a/b/c", "a.bin"),
    ("application/x-gzip", "x.tar.gz"),
    (None, "x.tar.gz"),
    (None, "x.tgz"),
    ("text/plain", "a.pdf"),
)


def download_vectors() -> dict[str, Json]:
    for _, name in DECLARED_TYPES:
        assert ARTIFACT_NAME.fullmatch(name) is not None, name
    return {
        "download_name": [[name, download_name(name)] for name in SUGGESTED_NAMES],
        "download_type": [
            [declared, name, download_type(declared, name)]
            for declared, name in DECLARED_TYPES
        ],
        "artifact_name": [
            [name, ARTIFACT_NAME.fullmatch(name) is not None]
            for name in ("a", "a.b", ".a", "a.", "a" * 100, "a" * 101, "a b", "é", "")
        ],
    }


FRAME_PREFIX_BYTES = 4
SHOWN_URL = "https://journal.test/papers/tidewater.pdf"
DOCUMENTS = (
    (SHOWN_URL, "survey.pdf", "application/pdf"),
    (SHOWN_URL + "?x=1", "", "application/pdf; qs=0.9"),
    ("https://journal.test/download", "", "application/pdf"),
    ("https://journal.test/", "", "application/pdf"),
    (SHOWN_URL, "", "application/octet-stream"),
    (SHOWN_URL, "", None),
    ("https://journal.test/feed", "", "application/atom+xml"),
    ("https://journal.test/song", "", "audio/midi"),
    ("https://journal.test/photo", "", "IMAGE/JPEG"),
    ("https://journal.test/notes", "", "text/plain; charset=utf-8"),
    ("https://journal.test/blob", "", "application/octet-stream"),
    ("https://journal.test/blob", "", "application/x-unknown-thing"),
    ("https://journal.test/a%20b%2Fc%E2%82%AC.pdf", "", None),
    ("https://journal.test/%2e%2e", "", "text/plain"),
    ("https://journal.test/r%C3%A9sum%C3%A9", "", "application/pdf"),
    ("https://journal.test/x", "Bericht Ü.PDF", None),
    ("https://journal.test/x", "../../etc/passwd", "text/plain"),
    ("file:///home/me/report", "", "application/pdf"),
    ("http://[bad/x.pdf", "", "application/pdf"),
    ("http://[bad/x.pdf", "named.pdf", "application/pdf"),
    ("not a url at all", "", "text/csv"),
)
SHOWN_FILES = (
    (SHOWN_URL, "application/pdf", "", 599),
    (SHOWN_URL, "application/pdf", "survey", None),
    (SHOWN_URL, "text/plain", "", 0),
    ("https://journal.test/data", "application/json", "", 12),
    ("http://[bad/x.pdf", "application/pdf", "", None),
)
PAGE_TYPES = (
    "text/html; charset=utf-8",
    "application/xhtml+xml",
    " TEXT/HTML ",
    "application/pdf",
    "text/plain",
    "image/png",
    "",
    None,
)


def payload(message: dict[str, object]) -> str:
    return encode_frame(message)[FRAME_PREFIX_BYTES:].decode()


def shown_document_vectors() -> dict[str, Json]:
    return {
        "document_file": [
            [
                *document,
                outcome(lambda document=document: list(document_file(*document))),
            ]
            for document in DOCUMENTS
        ],
        "is_page_type": [[declared, is_page_type(declared)] for declared in PAGE_TYPES],
        "shown_file_entry": [
            [
                *shown,
                outcome(
                    lambda shown=shown: payload(
                        shown_file_entry(DriverShownFile(*shown))
                    )
                ),
            ]
            for shown in SHOWN_FILES
        ],
    }


LONG_WIDTH = "1" + "0" * 4299
SRCSETS = (
    "https://cdn.test/w_400,h_300/a.jpg 400w, b.jpg 2x,c.jpg,\n  d.jpg 1600w",
    "",
    " , ,, ",
    "a.jpg,b.jpg",
    "a.jpg 100w 2x, b.jpg 2x 100w, c.jpg 1.5x, d.jpg .5x, e.jpg 1e2x, f.jpg 1E-1x",
    "a.jpg 1.x, b.jpg x, c.jpg w, d.jpg 0x, e.jpg 0w, f.jpg 007w, g.jpg +1x",
    "a.jpg 1e999x, b.jpg 1e+2x, c.jpg 2e5e5x, d.jpg 1.5.5x",
    "a.jpg (100w, 2x), b.jpg 300w",
    "a.jpg 100w (unclosed, b.jpg 2x",
    "a.jpg )) 100w, b.jpg 2x",
    "a.jpg \u0661\u0662w, b.jpg \u0663.\u0665x, c.jpg \uff17w",
    "a.jpg\u3000100w\u3000, b.jpg\x1c2x",
    "a.jpg,, 100w",
    "é.jpg 10w, 中.png 2x",
    "a.jpg " + LONG_WIDTH + "w",
    "a.jpg 0" + LONG_WIDTH + "w",
    "a.jpg 1" + LONG_WIDTH + "w",
    "a.jpg " + "\u0661" * 4301 + "w",
    "a.jpg " + "0" * 4300 + "w",
    "a.jpg " + "9" * 309 + "w",
    "a.jpg " + "9" * 308 + "w",
)
SOURCE_BASE = "https://shop.test/gallery/"
SOURCES = (
    (
        SOURCE_BASE,
        "photo.jpg",
        SOURCE_BASE + "photo-400.jpg",
        [
            "wide-1200.avif 1200w, wide-2000.avif 2000w",
            "photo-400.jpg 400w, photo-1600.jpg 1600w",
        ],
        200.0,
    ),
    (
        SOURCE_BASE,
        "a.png",
        "",
        ["a@2x.png 2x, https://img.test/a@3x.png 3x, a-500.png 500w"],
        200.0,
    ),
    (SOURCE_BASE, " plain.png ", "", [""], 0.0),
    (SOURCE_BASE, "", "blob:x", [], 0.0),
    (SOURCE_BASE, "", "", [], 0.0),
    (SOURCE_BASE, "\u3000", "", [], 0.0),
    (SOURCE_BASE, "a.png", "", ["b.png 1x, c.png 100w"], 100.0),
    (SOURCE_BASE, "a.png", "", ["b.png 100w, c.png 1x"], 100.0),
    (SOURCE_BASE, "a.png", "", ["b.png 0.5x"], -50.0),
    (SOURCE_BASE, "a.png", "", ["b.png 0.5x, c.png 0x"], 0.5),
    (SOURCE_BASE, "a.png", "", ["b.png 1e999x, c.png 1e999x"], 3.0),
    (SOURCE_BASE, "a.png", "", ["b.png 0w"], 0.0),
    (SOURCE_BASE, "../up.png", "", [], 0.0),
    (SOURCE_BASE, "//other.test/x.png", "", [], 0.0),
    (SOURCE_BASE, "a.png", "", ["http://[bad/x.png 9000w"], 0.0),
    (SOURCE_BASE, "a.png", "", ["http://[bad/x.png 1w"], 0.0),
    ("http://[bad/", "a.png", "", [], 0.0),
    (SOURCE_BASE, "a.png", "", ["b.png " + "9" * 309 + "w"], 0.0),
    (SOURCE_BASE, "a.png", "", ["b.png 2x", "c.png 1" + LONG_WIDTH + "w"], 0.0),
)
DATA_URLS = (
    "data:image/png;base64,iVBORw==",
    "data:image/svg+xml,%3Csvg/%3E",
    "https://shop.test/a.png",
    "DATA:image/gif;BASE64,R0lGODlh",
    "data:,plain",
    "data:image/png;base64",
    "data:;base64,aGk=",
    "data: image/png ; Base64 ,aGk",
    "data:image/png;base64,aGk=;x",
    "data:image/png;base64,a",
    "data:image/png;base64,a%C3%A9",
    "data:image/png;base64,%E2%82%ACaGk=",
    "data:image/png;base64,aG k=",
    "data:image/png;base64,aGk=aGk=",
    "data:text/plain,%E2%82%AC%zz%",
    "data:text/plain,é,x",
    "dat:a,b",
    "da",
    "data:",
    "data:,",
)
MEDIA = (
    ("image", "https://a.test/i/photo-1600.png?s=1", "image/png"),
    ("image", "https://a.test/render.php", "image/webp; q=1"),
    ("poster", "https://a.test/v/", "image/jpeg"),
    ("canvas", None, "image/png"),
    ("background", "https://a.test/hero.svg", "text/plain"),
    ("image", "https://a.test/login.png", "text/html; charset=utf-8"),
    ("svg", "HTTPS://a.test/Pic%20One.SVG", None),
    ("image", "ftp://a.test/pic.png", "image/png"),
    ("image", "blob:https://a.test/0f3c", "image/png"),
    ("image", "data:image/png;base64,iVBORw==", "image/png"),
    ("image", "https://a.test/archive.tar.gz", "image/png"),
    ("image", "https://a.test/noext", "image/x-unknown"),
    ("image", "https://a.test/noext", "audio/midi"),
    ("image", "https://a.test/photo.jpeg", "IMAGE/JPEG"),
    ("image", "https://a.test/photo.jpg", "image/jpeg"),
    ("image", "https://a.test/%2e%2e", "image/png"),
    ("image", "https://a.test/a%2Fb.png", None),
    ("image", "https://a.test/r%C3%A9sum%C3%A9", "image/avif"),
    ("image", "http://[bad/x.png", "image/png"),
    ("image", "not a url", "image/png"),
    ("image", "https://a.test/x.png", "binary/octet-stream"),
    ("image", "https://a.test/x.png", ""),
)
STORABLE = (
    (1, "image/png"),
    (1, "text/html"),
    (0, "image/png"),
    (DOWNLOAD_MAX_BYTES, "image/svg+xml"),
    (DOWNLOAD_MAX_BYTES + 1, "image/png"),
    (1, "IMAGE/PNG"),
)


def float_bits(value: float | None) -> Json:
    return None if value is None else struct.unpack("<Q", struct.pack("<d", value))[0]


def page_media_vectors() -> dict[str, Json]:
    return {
        "parse_srcset": [
            [
                srcset,
                outcome(
                    lambda srcset=srcset: [
                        [
                            candidate.url,
                            None if candidate.width is None else str(candidate.width),
                            float_bits(candidate.density),
                        ]
                        for candidate in parse_srcset(srcset)
                    ]
                ),
            ]
            for srcset in SRCSETS
        ],
        "largest_source": [
            [
                *source,
                outcome(
                    lambda source=source: largest_source(
                        base=source[0],
                        src=source[1],
                        current_src=source[2],
                        srcsets=source[3],
                        layout_width=source[4],
                    )
                ),
            ]
            for source in SOURCES
        ],
        "data_url_body": [
            [url, None if body is None else [body.content.hex(), body.declared_type]]
            for url in DATA_URLS
            for body in [data_url_body(url)]
        ],
        "media_file": [
            [
                *media,
                outcome(
                    lambda media=media: list(
                        media_file(
                            MediaKind(media[0]),
                            media[1],
                            DriverMediaBody(b"x", media[2]),
                        )
                    )
                ),
            ]
            for media in MEDIA
        ],
        "is_storable": [
            [size, media_type, is_storable(DriverMediaBody(b"x" * size), media_type)]
            for size, media_type in STORABLE
        ],
    }


PAGE_SCRIPTS = (
    (
        120,
        3,
        (
            ("put", "w", ("https://a.test/", "https://a.test/final"), "body", 100.0),
            ("get", "w", "https://a.test/", 219.0),
            ("get", "w", "https://a.test/final", 219.0),
            ("get", "w", "https://a.test/", 220.0),
            ("get", "w", "https://a.test/final", 219.0),
        ),
    ),
    (
        120,
        3,
        (
            ("put", "w", ("https://a.test/",), "body", 100.0),
            ("get", "other", "https://a.test/", 100.0),
            ("get", "w", "https://a.test/", 100.0),
        ),
    ),
    (
        120,
        3,
        (
            ("put", "w", ("https://a.test/",), "mine", 100.0),
            ("put", "other", ("https://a.test/",), "theirs", 100.0),
            ("forget", "w"),
            ("get", "w", "https://a.test/", 100.0),
            ("get", "other", "https://a.test/", 100.0),
            ("forget", "nobody"),
            ("get", "other", "https://a.test/", 100.0),
        ),
    ),
    (
        120,
        3,
        (
            ("put", "w", ("https://a.test/0",), "0", 100.0),
            ("put", "w", ("https://a.test/1",), "1", 100.0),
            ("put", "w", ("https://a.test/2",), "2", 100.0),
            ("put", "w", ("https://a.test/0",), "0 again", 101.0),
            ("put", "w", ("https://a.test/3",), "3", 102.0),
            ("get", "w", "https://a.test/1", 102.0),
            ("get", "w", "https://a.test/0", 102.0),
            ("get", "w", "https://a.test/2", 102.0),
            ("get", "w", "https://a.test/3", 102.0),
        ),
    ),
    (
        120,
        2,
        (
            ("put", "w", ("a", "b", "c", "a"), "many", 0.0),
            ("get", "w", "b", 0.0),
            ("get", "w", "c", 0.0),
            ("get", "w", "a", 0.0),
        ),
    ),
    (
        10,
        2,
        (
            ("put", "w", ("a",), "old", 0.0),
            ("put", "w", ("b",), "new", 5.0),
            ("get", "w", "a", 10.0),
            ("put", "w", ("c",), "newer", 10.0),
            ("get", "w", "b", 10.0),
            ("get", "w", "c", 10.0),
            ("get", "w", "b", 14.999),
            ("get", "w", "b", 15.0),
        ),
    ),
    (
        0,
        1,
        (
            ("put", "w", ("a",), "now", 5.0),
            ("get", "w", "a", 5.0),
            ("put", "w", ("b",), "clock back", 5.0),
            ("get", "w", "b", 4.0),
        ),
    ),
    (
        120,
        0,
        (
            ("put", "w", ("a",), "gone", 0.0),
            ("get", "w", "a", 0.0),
            ("put", "w", (), "nothing", 0.0),
        ),
    ),
)


def page_script(keep_seconds: int, capacity: int, operations: Sequence) -> Json:
    pages = RecentPages(lambda: now, keep_seconds=keep_seconds, capacity=capacity)
    now = 0.0
    results: list[Json] = []
    for operation in operations:
        match operation:
            case ("put", workspace, urls, text, loaded_at):
                pages.put(workspace, urls, LoadedPage("", "", text, "", loaded_at))
                results.append([*operation[:2], list(urls), text, loaded_at])
            case ("get", workspace, url, at):
                now = at
                page = pages.get(workspace, url)
                results.append([*operation, None if page is None else page.text])
            case ("forget", workspace):
                pages.forget(workspace)
                results.append(list(operation))
    return [keep_seconds, capacity, results]


def recent_page_vectors() -> dict[str, Json]:
    return {"scripts": [page_script(*script) for script in PAGE_SCRIPTS]}


ENGINES = {engine.name: engine for engine in SEARCH_ENGINES}
SEARCH_TARGET = "https://example.org/docs?a=1&b=2"


def bing_wrapped(target: str) -> str:
    encoded = base64.urlsafe_b64encode(target.encode()).decode().rstrip("=")
    return f"https://www.bing.com/ck/a?!&&p=abc&u=a1{encoded}&ntb=1"


QUERIES_TO_SEARCH = ("c++ & rust", "x", "", "é 中/?", "  spaced  out  ")
RESULT_HREFS = (
    (
        "duckduckgo",
        "https://duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fdocs%3Fa%3D1%26b%3D2&rut=9",
    ),
    ("bing", bing_wrapped(SEARCH_TARGET)),
    ("duckduckgo", SEARCH_TARGET),
    ("bing", SEARCH_TARGET),
    ("bing", "https://www.bing.com/images/search?q=x"),
    ("duckduckgo", "https://duckduckgo.com/?q=x&ia=web"),
    (
        "duckduckgo",
        "https://duckduckgo.com/l/?uddg=https%3A%2F%2Fduckduckgo.com%2F%3Fq%3Dx",
    ),
    ("duckduckgo", "https://duckduckgo.com/l/?rut=1"),
    ("bing", "https://www.bing.com/ck/a?u=not-base64-marker"),
    ("bing", "https://www.bing.com/ck/a?u=a1***"),
    ("duckduckgo", "https://duckduckgo.com/l/?uddg=javascript%3Aalert(1)"),
    ("duckduckgo", "javascript:void(0)"),
    ("duckduckgo", "mailto:a@example.org"),
    ("duckduckgo", "http://[bad"),
    ("duckduckgo", "https://example.org/l/?uddg=https%3A%2F%2Fother.example%2F"),
    ("duckduckgo", "https://html.duckduckgo.com/l/?uddg=https%3A%2F%2Fa.example%2F"),
    ("duckduckgo", "https://notduckduckgo.com/l/?uddg=https%3A%2F%2Fa.example%2F"),
    ("duckduckgo", "HTTPS://DuckDuckGo.COM/l/?uddg=https%3A%2F%2Fa.example%2F"),
    ("duckduckgo", "https://duckduckgo.com/l/?uddg="),
    ("duckduckgo", "https://duckduckgo.com/l/?uddg=a&uddg=https%3A%2F%2Fa.example%2F"),
    ("duckduckgo", "https://duckduckgo.com/l/?uddg=https%3A%2F%2F%5Bbad%2F"),
    (
        "duckduckgo",
        "https://duckduckgo.com/l/?uddg=https%3A%2F%2Fr%C3%A9sum%C3%A9.example%2F%E2%82%AC",
    ),
    ("duckduckgo", "https://duckduckgo.com/l/?uddg=%FF"),
    ("duckduckgo", "https://duckduckgo.com/L/?uddg=https%3A%2F%2Fa.example%2F"),
    ("bing", "https://bing.com/ck/a?u=a1aHR0cHM6Ly9hLmV4YW1wbGUv"),
    ("bing", "https://www.bing.com/ck/a?u=a1aHR0cHM6Ly9hLmV4YW1wbGUv=="),
    ("bing", "https://www.bing.com/ck/a?u=a1aHR0cHM6Ly9hLmV4YW1wbGUvP3g9Pz8-"),
    ("bing", "https://www.bing.com/ck/a?u=a1aHR0cHM6Ly9hLmV4YW1wbGUvP3g9Pz8_"),
    ("bing", "https://www.bing.com/ck/a?u=a1_w"),
    ("bing", "https://www.bing.com/ck/a?u=a1"),
    ("bing", "https://www.bing.com/ck/a?u=a1a"),
    ("bing", "https://www.bing.com/ck/a?u=A1aHR0cHM6Ly9hLmV4YW1wbGUv"),
    ("bing", "https://www.bing.com/ck/a?u=a1aHR0cHM6Ly9zdWIuYmluZy5jb20v"),
    ("bing", "https://www.bing.com/ck/a?u=a1%C3%A9"),
    ("bing", "https://www.bing.com/ck/a?u=a1aHR0c%20HM6Ly9hLmV4YW1wbGUv"),
    ("duckduckgo", "https://"),
    ("duckduckgo", "https://user@/x"),
    ("duckduckgo", "https://a.example:99999/x"),
    ("duckduckgo", "ftp://a.example/x"),
    ("duckduckgo", "//a.example/x"),
    ("duckduckgo", "\x00 https://a.example/\tx"),
)


def numbered(count: int) -> list[Json]:
    return [
        {
            "href": f"https://site{index}.example/",
            "title": f"Title {index}",
            "snippet": f"Snippet {index}",
        }
        for index in range(count)
    ]


def titled(*titles: Json) -> list[Json]:
    return [
        {"href": f"https://t{index}.example/", "title": title, "snippet": title}
        for index, title in enumerate(titles)
    ]


def nested(depth: int) -> Json:
    value: Json = "deep"
    for _ in range(depth):
        value = [value]
    return value


RAW_RESULTS = (
    ("duckduckgo", numbered(10), 3),
    ("duckduckgo", numbered(10), 0),
    ("duckduckgo", numbered(3), -1),
    ("duckduckgo", numbered(3), 3),
    (
        "duckduckgo",
        [
            {"href": "https://a.example/", "title": "A", "snippet": ""},
            {"href": "https://a.example/", "title": "A again", "snippet": ""},
            {"href": "https://b.example/", "title": "   ", "snippet": "x"},
            {"href": "https://b.example/", "title": "B later", "snippet": "x"},
            {"href": "https://duckduckgo.com/about", "title": "About", "snippet": ""},
            {"href": 7, "title": "Bad", "snippet": ""},
            {"href": None, "title": "None", "snippet": ""},
            {"title": "Missing"},
            "not a mapping",
            ["https://x.example/", "list"],
            {"href": "https://c.example/", "title": "C"},
        ],
        8,
    ),
    (
        "duckduckgo",
        [
            {
                "href": "https://a.example/",
                "title": "  Many\n  spaces\t here ",
                "snippet": "word " * 200,
            }
        ],
        8,
    ),
    ("duckduckgo", None, 8),
    ("duckduckgo", "text", 8),
    ("duckduckgo", {"href": "https://a.example/", "title": "x"}, 8),
    ("duckduckgo", 4, 8),
    ("duckduckgo", [], 8),
    (
        "duckduckgo",
        titled(
            True,
            False,
            0,
            1,
            -5,
            1.5,
            1e16,
            1e-7,
            -0.0,
            0.0,
            100.0,
            [],
            {},
            [1, "a'b", None, True, {"k": "v\n"}],
            {"a": [1.0], "b\"'": "x"},
            ["it's"],
            ['say "hi"'],
            ["both ' and \""],
            ["tab\there", "nul\x00", "del\x7f"],
            ["\x85\xa0\xad\u200b \U000e0001\U0001f600é中"],
            ["back\\slash"],
            [nested(50)],
        ),
        40,
    ),
    (
        "duckduckgo",
        titled(
            "x\x00y",
            "\x1c\x1d\x1e\x1f\x85\xa0　  ",
            "a\x0bb\x0cc",
            "\U0001f600 emoji é",
            "\ud83d lone",
            "lone end \udc00",
            ["\ud83d"],
            "😀 paired",
        ),
        40,
    ),
    (
        "duckduckgo",
        titled(
            "t" * 160,
            "t" * 161,
            "word " * 40,
            "w" * 156 + " " + "x" * 10,
            "\ud83d" * 161,
            "\U0001f600" * 161,
            "a" + " " * 300 + "b",
        ),
        40,
    ),
    (
        "bing",
        [
            {"href": bing_wrapped(SEARCH_TARGET), "title": "Docs", "snippet": "s"},
            {"href": SEARCH_TARGET, "title": "Docs again", "snippet": "s"},
            {
                "href": "https://www.bing.com/ck/a?u=a1_w",
                "title": "Bad",
                "snippet": "s",
            },
        ],
        8,
    ),
    (
        "bing",
        [
            {"href": "https://a.example/", "title": "First", "snippet": "s"},
            {
                "href": "https://www.bing.com/ck/a?u=a1%C3%A9",
                "title": "Crash",
                "snippet": "",
            },
        ],
        8,
    ),
    (
        "bing",
        [
            {"href": "https://a.example/", "title": "First", "snippet": "s"},
            {
                "href": "https://www.bing.com/ck/a?u=a1%C3%A9",
                "title": "Crash",
                "snippet": "",
            },
        ],
        1,
    ),
)


def wire(value: Json) -> str:
    return payload({"raw": value})


def search_vectors() -> dict[str, Json]:
    return {
        "search_url": [
            [engine.name, query, search_url(engine, query)]
            for engine in SEARCH_ENGINES
            for query in QUERIES_TO_SEARCH
        ],
        "decode_result_url": [
            [
                name,
                href,
                outcome(
                    lambda name=name, href=href: decode_result_url(ENGINES[name], href)
                ),
            ]
            for name, href in RESULT_HREFS
        ],
        "parse_results": [
            [
                name,
                wire(raw),
                limit,
                outcome(
                    lambda name=name, raw=raw, limit=limit: payload(
                        {
                            "results": [
                                {
                                    "title": result.title,
                                    "url": result.url,
                                    "snippet": result.snippet,
                                }
                                for result in parse_results(
                                    ENGINES[name], json.loads(wire(raw))["raw"], limit
                                )
                            ]
                        }
                    )
                ),
            ]
            for name, raw, limit in RAW_RESULTS
        ],
    }


CLIPPED = (
    (" Short ", 40),
    ("Tidewater coastal resilience app for harbour towns", 40),
    ("abcdefghijklmnop", 10),
    ("", 40),
    ("   ", 40),
    ("a" * 40, 40),
    ("a" * 41, 40),
    ("a " + "b" * 50, 40),
    (" " + "b" * 50, 40),
    ("word  \n\t word\x1c\x85end of the line that runs on and on", 20),
    ("é" * 15 + " " + "中" * 30, 20),
    ("one two three", 1),
    ("one two three", 2),
    ("ab cd", 4),
    ("ab   　cd ef", 6),
)
VIEWPORTS = (
    None,
    (1280, 720),
    (2560, 1440),
    (100, 5000),
    (0, 0),
    (1281, 1),
    (-5000, -1),
)


def point(values: Sequence[float] | None) -> DriverPoint | None:
    return None if values is None else DriverPoint(*values)


def placement(values: Sequence[float] | None) -> DriverPlacement | None:
    if values is None:
        return None
    x, y, width, height = values
    return DriverPlacement(
        DriverBox(x, y + 500, width, height), DriverPoint(x, y), PAGE_ORIGIN
    )


type Side = float | str
type Sides = tuple[Side, Side, Side, Side]
type Shape = tuple[Sequence[Sides | None], tuple[float, float] | None]
type FloatShape = tuple[list[list[float] | None], tuple[float, float] | None]
type ToldCase = tuple[
    list[Json],
    list[str] | None,
    Sequence[str | None] | str,
    Shape | str,
    float | str | None,
    tuple[float, float],
]
RAISES = "raise"


class ScriptedRows:
    def __init__(
        self, texts: Sequence[str | None] | None, geometry: FloatShape | None
    ) -> None:
        self.texts = texts
        self.geometry_reply = geometry

    async def row_texts(
        self, tab_id: str, targets: Sequence[object]
    ) -> tuple[str | None, ...]:
        if self.texts is None:
            raise RuntimeError(tab_id)
        return tuple(self.texts)

    async def geometry(
        self, tab_id: str, targets: Sequence[object], *, shown: bool = False
    ) -> DriverGeometry:
        if self.geometry_reply is None:
            raise RuntimeError(tab_id)
        placements, viewport = self.geometry_reply
        return DriverGeometry(
            PAGE_ORIGIN, tuple(placement(item) for item in placements), point(viewport)
        )


def buttons(*names: Json, ref: bool = True) -> list[Json]:
    return [
        {"ref": f"@e{index}", "role": "button", "name": name}
        if ref
        else {"role": "button", "name": name}
        for index, name in enumerate(names, start=1)
    ]


TOLD: tuple[ToldCase, ...] = (
    (
        buttons("Edit", "Edit", "Edit", "Add role"),
        None,
        ["Designer at Acme", "Writer at Initech", None],
        ([(12, 34, 56, 18)], (1280, 720)),
        None,
        (0, 0),
    ),
    (buttons("Save", "Cancel"), None, "raise", "raise", None, (0, 0)),
    (
        buttons("Edit", "Edit", "Edit"),
        None,
        ["Same row", "Same  row", ""],
        ([(10, 20, 30, 40), None, (1.5, 2.5, 0.5, -0.5)], (2560, 1440)),
        None,
        (0, 0),
    ),
    (
        buttons("Edit", "Edit"),
        None,
        "raise",
        ([(100, 200, 50, 20), (300, 400, 50, 20)], None),
        2.0,
        (50, 100),
    ),
    (buttons("Edit", "Edit"), None, ["only one"], "raise", None, (0, 0)),
    (buttons("Edit", "Edit"), None, ["   ", "x"], ([], None), None, (0, 0)),
    (buttons("Edit", "Edit"), None, [], ([(1, 2, 3, 4)], None), 0.0, (0, 0)),
    (
        buttons("Edit", "Edit"),
        None,
        [],
        ([(1, 2, 3, 4), (5, 6, 7, 8)], (3840, 100)),
        None,
        (0, 0),
    ),
    (
        buttons("Edit", "Edit"),
        None,
        [],
        ([(1, 2, 3, 4), ("inf", 6, 7, 8)], None),
        None,
        (0, 0),
    ),
    (
        buttons("Edit", "Edit"),
        None,
        [],
        ([(1, 2, 3, 4), (5, "nan", 7, 8)], None),
        None,
        (0, 0),
    ),
    (buttons("Edit", "Edit"), None, [], ([(1, 2, 3, 4)], None), "nan", (0, 0)),
    (buttons("Edit", "Edit"), None, [], ([(1, 2, 3, 4)], None), -1.0, (0, 0)),
    (
        buttons("Edit", "Edit"),
        None,
        [],
        ([(2.5, 3.5, -2.5, 9.2e18)], None),
        None,
        (0, 0),
    ),
    (
        buttons("Edit", "Edit", "Edit"),
        ["@e1", "@e3"],
        ["first", "third"],
        "raise",
        None,
        (0, 0),
    ),
    (buttons(1, 1.0, True), None, ["a", "b", "c"], "raise", None, (0, 0)),
    (
        buttons(0, False, -0.0, 0.5, 0.5),
        None,
        ["a", "b", "c", "d", "e"],
        "raise",
        None,
        (0, 0),
    ),
    (buttons(None, None), None, ["a", "b"], "raise", None, (0, 0)),
    (buttons(["x"], ["x"]), None, ["a", "b"], "raise", None, (0, 0)),
    (buttons({"k": 1}, "Edit"), None, [], "raise", None, (0, 0)),
    (
        [
            {"ref": "@e1", "role": "link", "name": "More", "url": "https://a.test/1"},
            {"ref": "@e2", "role": "link", "name": "More", "url": "https://a.test/2"},
            {"ref": "@e3", "role": "link", "name": "More", "text": "t"},
            {"ref": "@e4", "role": "link", "name": "More", "text": "t", "url": None},
        ],
        None,
        ["x", "y", "z", "w"],
        "raise",
        None,
        (0, 0),
    ),
    (
        [
            {
                "ref": 7,
                "role": "button",
                "name": "Edit",
                "within": "old",
                "box": [1, 2, 3, 4],
            },
            {"ref": None, "role": "button", "name": "Edit"},
        ],
        ["7", "None"],
        ["row seven", ""],
        ([(9, 9, 9, 9)], None),
        None,
        (0, 0),
    ),
    (
        buttons("Edit", "Edit", ref=False),
        ["None"],
        ["shared", "shared"],
        ([(1, 1, 1, 1), (2, 2, 2, 2)], None),
        None,
        (0, 0),
    ),
    (buttons("Edit", "Edit"), None, ["a" * 60, "a" * 61], "raise", None, (0, 0)),
)
SUFFIX_ROWS = (
    {},
    {"within": "Designer at Acme"},
    {"within": 'say "hi" \\ é\n\x00\x7f '},
    {"within": ""},
    {"within": None},
    {"within": None, "box": None},
    {"box": [12, 34, 56, 18]},
    {"box": [-1, 0, 99999999999999999999, 2]},
    {"within": "x", "box": [1, 2, 3, 4]},
    {"within": "x", "box": "bad"},
    {"within": 5},
    {"within": None, "box": [1, 2, 3]},
    {"box": [1, 2, 3, 4.0]},
    {"box": [1, 2, 3, True]},
    {"box": "1,2,3,4"},
    {"box": {"x": 1}},
)
SURROGATE_SUFFIX_ROWS = ({"within": "row \ud800"},)


def number(value: Side) -> float:
    return float(value)


def told_vector(
    matches: list[Json],
    ref_keys: list[str] | None,
    texts: Sequence[str | None] | str,
    geometry: Shape | str,
    look_scale: float | str | None,
    origin: tuple[float, float],
) -> Json:
    rows = json.loads(wire(matches))["raw"]
    keys = [str(row.get("ref")) for row in rows] if ref_keys is None else ref_keys
    replies = None if isinstance(texts, str) else texts
    shaped: FloatShape | None = (
        None
        if isinstance(geometry, str)
        else (
            [
                None if item is None else [number(side) for side in item]
                for item in geometry[0]
            ],
            geometry[1],
        )
    )
    scale = None if look_scale is None else number(look_scale)

    def told() -> Json:
        result = asyncio.run(
            tell_apart(
                cast("SemanticDriver", ScriptedRows(replies, shaped)),
                "tab-1",
                rows,
                dict.fromkeys(keys, object()),
                scale,
                DriverPoint(*origin),
            )
        )
        return payload({"rows": list(result)})

    return [
        wire(matches),
        keys,
        RAISES if replies is None else list(replies),
        RAISES
        if shaped is None
        else [
            [
                None if item is None else [repr(side) for side in item]
                for item in shaped[0]
            ],
            None if shaped[1] is None else list(shaped[1]),
        ],
        None if scale is None else repr(scale),
        list(origin),
        outcome(told),
    ]


def told_apart_vectors() -> dict[str, Json]:
    return {
        "clip_words": [
            [text, limit, clip_words(text, limit)] for text, limit in CLIPPED
        ],
        "page_look_scale": [
            [
                None if viewport is None else list(viewport),
                repr(page_look_scale(point(viewport))),
            ]
            for viewport in VIEWPORTS
        ],
        "tell_apart": [told_vector(*case) for case in TOLD],
        "told_apart_suffix": [
            [
                wire(row),
                outcome(lambda row=row: _told_apart(json.loads(wire(row))["raw"])),
            ]
            for row in SUFFIX_ROWS
        ],
        "told_apart_suffix_wire": [
            [wire(row), payload({"suffix": _told_apart(json.loads(wire(row))["raw"])})]
            for row in SURROGATE_SUFFIX_ROWS
        ],
    }


MODALS = (
    {"role": "dialog", "name": "Sign up", "inert": 12, "close": "@e9"},
    {"role": "alertdialog", "name": "Saving", "inert": 1},
    {"role": "dialog", "name": "Cookies", "inert": 3, "reject": "@e4"},
    {"role": "dialog", "name": "Cookies", "inert": 3, "reject": "@e4", "close": "@e5"},
    {"role": "dialog", "inert": 0, "close": "@e2"},
    {"role": "dialog", "name": None, "inert": 2},
    {"role": "dialog", "name": 5, "inert": 2},
    {"role": "dialog", "name": "", "inert": 2},
    {"role": "dialog", "name": 'say "hi"\n\\ é\x00\x7f ', "inert": 2},
    {"role": "dialog", "name": "lone \ud83d", "inert": 2, "close": "@e\udc00"},
    {"role": "dialog", "inert": 1.0},
    {"role": "dialog", "inert": True},
    {"role": "dialog", "inert": 2.5},
    {"role": "dialog", "inert": None},
    {"role": "dialog", "inert": "1"},
    {"role": "dialog", "inert": -1},
    {"role": "dialog", "inert": 1, "reject": 4, "close": "@e1"},
    {"role": "dialog", "inert": 1, "reject": None, "close": None},
    {"inert": 1},
    {"role": None, "inert": 1},
    {"role": ["x", 1], "inert": {"a": "b"}},
)
DISMISSED = (
    {"role": "dialog", "name": "Cookies", "consent": "refused"},
    {"role": "dialog", "name": "Promo"},
    {"role": "dialog", "name": "Promo", "consent": "accepted"},
    {"role": "dialog", "name": "Promo", "consent": None},
    {"role": "alertdialog"},
    {"role": "dialog", "name": 7, "consent": "refused"},
    {"role": "dialog", "name": 'quote " and \\ and \t'},
    {"role": "dialog", "name": "lone \udfff"},
    {},
    {"role": 3.0, "consent": ["refused"]},
)


def notice_vectors() -> dict[str, Json]:
    return {
        "modal_notice": [
            [wire(row), payload({"notice": modal_notice(json.loads(wire(row))["raw"])})]
            for row in MODALS
        ],
        "dismissed_notice": [
            [
                wire(row),
                payload({"notice": dismissed_notice(json.loads(wire(row))["raw"])}),
            ]
            for row in DISMISSED
        ],
    }


def vector_files() -> dict[str, dict[str, Json]]:
    return {
        "downloads.json": download_vectors(),
        "modal-notices.json": notice_vectors(),
        "page-media.json": page_media_vectors(),
        "python-base64.json": base64_vectors(),
        "python-mimetypes.json": mime_vectors(),
        "python-text.json": text_vectors(),
        "shown-documents.json": shown_document_vectors(),
        "told-apart.json": told_apart_vectors(),
        "python-url.json": url_vectors(),
        "recent-pages.json": recent_page_vectors(),
        "search-results.json": search_vectors(),
    }


def compact(value: Json) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def rendered_json(data: dict[str, Json]) -> str:
    sections = []
    for key, value in data.items():
        if isinstance(value, list) and value:
            entries = ",\n".join(f"  {compact(entry)}" for entry in value)
            sections.append(f" {compact(key)}: [\n{entries}\n ]")
        else:
            sections.append(f" {compact(key)}: {compact(value)}")
    return "{\n" + ",\n".join(sections) + "\n}\n"


def rendered_files() -> dict[Path, str]:
    files = {
        VECTORS_DIRECTORY / name: rendered_json(data)
        for name, data in vector_files().items()
    }
    files[TABLES_PATH] = rendered_tables()
    return files


class WordingVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_python_produces(self) -> None:
        for path, text in rendered_files().items():
            if os.environ.get(WRITE_VARIABLE) == "1":
                path.write_text(text, encoding="utf-8")
            with self.subTest(path=path.relative_to(ROOT).as_posix()):
                self.assertEqual(
                    text,
                    path.read_text(encoding="utf-8") if path.exists() else "",
                    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run "
                    "python -m unittest tests.test_wording_vectors",
                )


if __name__ == "__main__":
    unittest.main()
