from __future__ import annotations

import json
import os
import re
import tempfile
import unicodedata
import unittest
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Final
from urllib.parse import urlsplit

from betake.data_paths import format_path, parse_path
from betake.uploads import (
    UPLOAD_MAX_BYTES,
    UPLOAD_MAX_NAME_BYTES,
    decode_upload,
    is_upload,
    read_upload,
)
from betake.web_addresses import UnsafeUrl, canonical_url
from tests.test_web_addresses import ACCEPTED, REFUSED

REPOSITORY_ROOT: Final = Path(__file__).resolve().parents[1]
FIXTURES: Final = REPOSITORY_ROOT / "fixtures" / "values"
WEB_ADDRESSES_PATH: Final = FIXTURES / "web-addresses.json"
DATA_PATHS_PATH: Final = FIXTURES / "data-paths.json"
UPLOADS_PATH: Final = FIXTURES / "uploads.json"
UNICODE_TABLES_PATH: Final = (
    REPOSITORY_ROOT / "crates" / "betake-values" / "src" / "unicode_tables.rs"
)
WRITE_VARIABLE: Final = "BETAKE_WRITE_VALUE_VECTORS"
LAST_CODE_POINT: Final = 0x10FFFF
LONG_INPUT_CHARACTERS: Final = 4096
LONG_PATH_STEPS: Final = 400
INTEGER_DIGIT_LIMIT: Final = 4300
ENCODED_MAX_CHARS: Final = 4 * -(-UPLOAD_MAX_BYTES // 3)

EDGE_URLS: Final[tuple[str, ...]] = (
    "https://xn--/",
    "https://xn--a/",
    "https://xn--ls8h.la/",
    "https://XN--LS8H.LA/",
    "https://a.xn--/",
    "https://xn--gladoor-2va.com./",
    "https://-xn--a-.com/",
    "https://xn--zz--.com/",
    "https://bücher.de/",
    "https://xn--bcher-kva.de/",
    "https://example.com./",
    "https://example.com.:8080/",
    "https://example.com..:8080/",
    "https://a./",
    "https://./",
    "https://../",
    "https://.",
    "http://localhost./",
    "http://1.2.3.4./",
    "http://0.0.0.0./",
    "https://%41.com/",
    "https://a%2eb.com/",
    "https://example.com/%",
    "https://example.com/%zz",
    "https://example.com/%2F%2e%2E/?q=%00#%ff",
    "https://example.com%3A80/",
    "http://[fe80::1%en0]/",
    "http://[fe80::1%25en0]:80/",
    "http://[fe80::1%]/",
    "http://[::1%25]/",
    "http://[::]/",
    "http://[::]:80/",
    "http://[1::]/",
    "http://[::1:0:0:1]/",
    "http://[1:0:0:1::1]/",
    "http://[1::1:0:0:1]/",
    "http://[1:0:0:2:0:0:0:3]/",
    "http://[1:0:0:2::3]/",
    "http://[1::2:0:0:3]/",
    "http://[0:0:1::]/",
    "http://[::1:0:0]/",
    "http://[1:2:3:4:5:6:7:8]/",
    "http://[1:2:3:4:5:6:7::]/",
    "http://[1:2:3:4:5:6::8]/",
    "http://[1:2:3:4:5:6:0:8]/",
    "http://[::2:3:4:5:6:7:8]/",
    "http://[0:2:3:4:5:6:7:8]/",
    "http://[1:2:3:4:5:6:7:8:9]/",
    "http://[12345::1]/",
    "http://[::ABCD]/",
    "http://[::abcd]/",
    "http://[00::1]/",
    "http://[::0001]/",
    "http://[::01]/",
    "http://[::1.2.3.4]/",
    "http://[::ffff:1.2.3.4]/",
    "http://[v1.x]/",
    "http://[]/",
    "http://[:]/",
    "http://[:::]/",
    "http://[::1::]/",
    "http://[::1]:/",
    "http://[::1]:0/",
    "http://[::1]:80/",
    "https://[::1]:443/",
    "https://[::1]:80/",
    "http://[::1]]/",
    "http://[[::1]]/",
    "http://[::1]:8080:1/",
    "http://x[::1]/",
    "http://[::1]@x/",
    "http://[g::1]/",
    "http://[::1 ]/",
    "https://example.com:00080/",
    "https://example.com:0080/",
    "https://example.com:-80/",
    "https://example.com:8_0/",
    "https://example.com: 80/",
    "https://example.com:\u0668\u0660/",
    "https://example.com:\uff18\uff10/",
    "https://example.com:1/",
    "https://example.com:9/",
    "https://example.com:99999/",
    "https://example.com:100000/",
    "https://example.com:443/",
    "https://example.com:80/",
    "http://example.com:443/",
    "http://example.com:80",
    "http://example.com:80?x",
    "http://example.com:80#x",
    "https://example.com:" + "9" * 5000 + "/",
    "https://example.com:0x50/",
    "https://example.com:" + "\N{MATHEMATICAL BOLD DIGIT EIGHT}" * 2 + "/",
    "HTTP://EXAMPLE.COM",
    "http+x://example.com/",
    "https1://example.com/",
    "1http://example.com/",
    "-http://example.com/",
    "h_ttp://example.com/",
    ":",
    "://example.com/",
    "http:",
    "http:/",
    "http://",
    "http:///",
    "http://#",
    "http://?",
    "http://a",
    "http://a#",
    "http://a?",
    "http://a/#",
    "http://a?b#c/d",
    "http://a#b?c/d",
    "http://-/",
    "http://_/",
    "http://-.-/",
    "http://0/",
    "http://00/",
    "http://0x/",
    "http://0X/",
    "http://1.2.3.04/",
    "http://1.2.3.4/",
    "http://1.2.3.255/",
    "http://1.2.3.256/",
    "http://1.2.3.4.example/",
    "http://example.1.2.3.4/",
    "http://a.0x1g/",
    "http://1e3/",
    "http://0x1.example/",
    "http://example.00/",
    "http://ex%41mple.com/",
    "https://example.com/?q=\u00e9&r=\U0001f600#\u4e2d",
    "https://example.com/\u00ad",
    "https://example.com/\u200b",
    "https://example.com/\u200e",
    "https://example.com/\u2028",
    "https://example.com/\u2029",
    "https://example.com/\u1680",
    "https://example.com/\u180e",
    "https://example.com/\u2000",
    "https://example.com/\u205f",
    "https://example.com/\ufeff",
    "https://example.com/\U000e0001",
    "https://example.com/\x1c",
    "https://example.com/\x0b",
    "https://example.com/\x0c",
    "https://example.com/\ufffd",
    "https://example.com/\ue000",
    "https://example.com/\U0010ffff",
    "https://example.com/\u0378",
    "https://\u212aelvin.com/",
    "https://exam\uff0eple.com/",
    "https://example.com\uff1a80/",
    "https://example.com\uff0f/",
    "https://a@/",
    "https://@/",
    "https://a:b@c:d@e/",
    "https://example.com/@",
    "https://example.com?@",
    "https://example.com#@",
    "https://example.com;x/",
    "https://example.com,x/",
    "https://exa'mple.com/",
    "https://example.com:80;x/",
    "https://" + "a" * 63 + "." + "b" * 63 + "." + "c" * 63 + "." + "d" * 61 + "/",
    "https://" + "a" * 63 + "." + "b" * 63 + "." + "c" * 63 + "." + "d" * 62 + "/",
    "https://" + "a" * 63 + "." + "b" * 63 + "." + "c" * 63 + "." + "d" * 61 + "./",
    "https://" + "a." * 126 + "b/",
    "https://" + "a." * 127 + "/",
    "https://" + "a." * 127 + "b/",
    "https://" + "a" * 64 + "/",
    "https://" + "a" * 300 + "/",
    "https://example.com/" + "a" * LONG_INPUT_CHARACTERS,
    "https://example.com/?" + "\u00e9" * LONG_INPUT_CHARACTERS,
    "https://" + "." * LONG_INPUT_CHARACTERS + "/",
    "https://example.com:" + "1" * LONG_INPUT_CHARACTERS + "/",
    "https://[" + ":" * LONG_INPUT_CHARACTERS + "]/",
)

URLSPLIT_INPUTS: Final[tuple[str, ...]] = (
    "http://a/",
    "http://A/",
    "http://a.B.c/",
    "http://a@b/",
    "http://a:p@b/",
    "http://@b/",
    "http://a@b@c/",
    "http://a:/",
    "http://a:80/",
    "http://a:080/",
    "http://a:0/",
    "http://a:65535/",
    "http://a:65536/",
    "http://a:-1/",
    "http://a:+1/",
    "http://a: 1/",
    "http://a:1:2/",
    "http://a:x/",
    "http://a:" + "9" * 5000 + "/",
    "http://[::1]/",
    "http://[::1]:8/",
    "http://[::1]:/",
    "http://[::A]/",
    "http://[FE80::1%Zone]/",
    "http://[fe80::1%]/",
    "http://[fe80::1%a%b]/",
    "http://[::1/",
    "http://::1]/",
    "http://x[::1]/",
    "http://[::1]x/",
    "http://[::1]x:1/",
    "http://[1.2.3.4]/",
    "http://[v1.a]/",
    "http://[V1.a]/",
    "http://[v1.]/",
    "http://[vz.a]/",
    "http://[x]@a/",
    "http://u@[::1]:5/",
    "http://a@[::1]@b/",
    "http://[::1]@[::2]/",
    "http://[::1][::2]/",
    "http://[]/",
    "http://[12345::]/",
    "http://[::ffff:1.2.3.4]/",
    "http://[::ffff:1.2.3.04]/",
    "  http://a/",
    "\x00\x1fhttp://a/",
    "h\tt\rt\np://a\t/",
    "http://a\n:8\t0/",
    "http://a#@b",
    "http://a?@b",
    "http://a/@b",
    "http://a?x#y",
    "//a/",
    "///a/",
    "a:b",
    "http:a",
    "http:/a",
    "1http://a/",
    "-http://a/",
    "h_ttp://a/",
    "http://",
    "http:",
    "",
    "HTTP://a/",
)

DATA_PATH_TEXTS: Final[tuple[str, ...]] = (
    '$.trims[1]["a key"]["@type"].$ok',
    "trims[0]",
    "$.trims[x]",
    "",
    "$",
    " $ ",
    "   ",
    "$.",
    ".a",
    "[0]",
    "a",
    "a.b",
    "a[0]",
    "$a",
    "$..a",
    "$.a.",
    "$[01]",
    "$[0][1]",
    "$[-1]",
    "$[ 1]",
    "$[1 ]",
    "$[]",
    "$[1",
    "$[\u0663]",
    "$[\u0661\u0662]",
    "$[\uff11]",
    "$[\N{MATHEMATICAL BOLD DIGIT SEVEN}]",
    "$[\u00b2]",
    "$[\u2167]",
    "$[" + "1" * INTEGER_DIGIT_LIMIT + "]",
    "$[" + "1" * (INTEGER_DIGIT_LIMIT + 1) + "]",
    "$[" + "0" * INTEGER_DIGIT_LIMIT + "1]",
    "$[" + "\u0661" * (INTEGER_DIGIT_LIMIT + 1) + "]",
    '$["a"]',
    '$[""]',
    '$["a b"]',
    '$["a\\"b"]',
    '$["a\\\\b"]',
    '$["a\\/b"]',
    '$["\\b\\f\\n\\r\\t"]',
    '$["\\u0001"]',
    '$["\\u001f\\u007f"]',
    '$["\\u00e9"]',
    '$["\\u00E9"]',
    '$["\\ud83d\\ude00"]',
    '$["\\ud83d"]',
    '$["\\ude00"]',
    '$["\\ude00\\ud83d"]',
    '$["\\ud83d\\u0041"]',
    '$["\\ud83d\\ud83d\\ude00"]',
    '$["\\ud83d\\u12"]',
    '$["\\ud83d\\u12g4"]',
    '$["\\ud83d\\x"]',
    '$["\\ud83d\\"]',
    '$["\\x"]',
    '$["\\\'"]',
    '$["\\u12"]',
    '$["\\u12g4"]',
    '$["\\u"]',
    '$["\\uD83D\\uDE00"]',
    '$["a\tb"]',
    '$["a\nb"]',
    '$["\x00"]',
    '$["\x1f"]',
    '$["\\\n"]',
    '$["\x7f"]',
    '$["\u0085"]',
    '$["\u2028"]',
    '$["é"]',
    '$["\U0001f600"]',
    '$["a"].b["c"][2]',
    "$['a']",
    '$["a"',
    '$["a"]x',
    '$["a"]]',
    '$["a\\"]',
    "$.@type",
    "$.\u00e9",
    "$.a\u00e9",
    "$.a\u0663",
    "$.a\u0300",
    "$.a\u00b2",
    "$.a\u2167",
    "$.a\u02b0",
    "$.a\u200c",
    "$.a\u203f",
    "$.a\U0001d7ce",
    "$.a\U0001f600",
    "$.$",
    "$.$$",
    "$._",
    "$.a-b",
    "$.0",
    "$.a b",
    "$.a.b.c",
    '"$.a"',
    "\u2003$.a\u2003",
    "\u0085$.a",
    "\x1c$.a\x1f",
    "\u200b$.a",
    "\ufeff$.a",
    "\t$.a\n",
    "$.a\u3000",
    "$\u3000.a",
    "a'b",
    'a"b',
    "a'b\"c",
    "a\\b",
    "\x00\x07\x08\x0b\x7f",
    "\u0085\u00a0\u00ad",
    "\u0378\ue000\U000e0001\U0010ffff",
    "\U0001f600\u4e2d\u00e9",
    "\u2028\u2029",
    "$" + ".a" * LONG_PATH_STEPS,
    "$" + "[0]" * LONG_PATH_STEPS,
    "$" + ".a" * LONG_PATH_STEPS + "!",
)

LAYOUT: Final[tuple[dict[str, object], ...]] = (
    {"kind": "file", "path": "photo.png", "content_hex": b"png bytes".hex()},
    {"kind": "file", "path": "empty.txt", "content_hex": ""},
    {"kind": "file", "path": "na\u00efve \U0001f600.txt", "content_hex": "00ff"},
    {"kind": "directory", "path": "sub"},
    {"kind": "directory", "path": "sub/inner"},
    {"kind": "file", "path": "sub/photo.png", "content_hex": b"inner".hex()},
    {"kind": "symlink", "path": "link.png", "target": "photo.png"},
    {"kind": "symlink", "path": "linkdir", "target": "sub/inner"},
    {"kind": "symlink", "path": "chain.png", "target": "link.png"},
    {"kind": "symlink", "path": "dangling.png", "target": "nowhere.png"},
    {"kind": "symlink", "path": "loop", "target": "loop"},
    {"kind": "symlink", "path": "ping", "target": "pong"},
    {"kind": "symlink", "path": "pong", "target": "ping"},
    {"kind": "symlink", "path": "up", "target": ".."},
    {"kind": "fifo", "path": "pipe"},
    {"kind": "sparse", "path": "large.bin", "size": UPLOAD_MAX_BYTES + 1},
)

TYPED_UPLOADS: Final[tuple[str, ...]] = (
    "photo.png",
    "empty.txt",
    "na\u00efve \U0001f600.txt",
    "./photo.png",
    "photo.png/",
    "photo.png/.",
    "sub/../photo.png",
    "missing/../photo.png",
    "sub//photo.png",
    "link.png",
    "chain.png",
    "linkdir/../photo.png",
    "linkdir/../../photo.png",
    "up",
    "missing.png",
    "dangling.png",
    "loop",
    "loop/x",
    "ping",
    "sub",
    "sub/",
    "sub/..",
    ".",
    "pipe",
    "large.bin",
)

WIRE_VALID: Final[dict[str, object]] = {
    "name": "a.png",
    "path": "/tmp/a.png",
    "content": "cG5n",
}

WIRE_CHANGES: Final[tuple[dict[str, object], ...]] = (
    {},
    {"name": ""},
    {"name": "."},
    {"name": ".."},
    {"name": "..."},
    {"name": "dir/a.png"},
    {"name": "a\x00b"},
    {"name": "a\\b"},
    {"name": "a" * UPLOAD_MAX_NAME_BYTES},
    {"name": "a" * (UPLOAD_MAX_NAME_BYTES + 1)},
    {"name": "\u00e9" * 127},
    {"name": "\u00e9" * 128},
    {"name": "\U0001f600" * 63},
    {"name": "\U0001f600" * 64},
    {"name": "\udcff" * 85},
    {"name": "\udcff" * 86},
    {"name": "\ud83d"},
    {"name": 5},
    {"name": None},
    {"path": "relative/a.png"},
    {"path": ""},
    {"path": "/"},
    {"path": "/a\x00b"},
    {"path": "//a"},
    {"path": "/\ud800"},
    {"path": 1},
    {"content": ""},
    {"content": "not base64 at all!"},
    {"content": "\U0001f600"},
    {"content": 7},
    {"content": True},
    {"extra": True},
)

WIRE_LENGTHS: Final[tuple[int, ...]] = (ENCODED_MAX_CHARS, ENCODED_MAX_CHARS + 1)

DECODED_CONTENTS: Final[tuple[str, ...]] = (
    "",
    "cG5n",
    "cG4=",
    "cA==",
    "cA=",
    "cA",
    "cG4",
    "c",
    "cG5nc",
    "=",
    "==",
    "===",
    "cG5n=",
    "cG5n==",
    "cG5n===",
    "cB==",
    "cG5=",
    "c===",
    "cG5n cG5n",
    "cG5n\n",
    "cG-_",
    "cG5n=cG5n",
    "c=G5n",
    "AAAA" * 3,
    "++//",
    "\u00e9AAA",
    "QR==",
    "QUK=",
    "cG5nQQ==",
    "cG5nQUI=",
    "cG5nQ==",
    "cG5nQUJ==",
    "cG5nQUI==",
)

DECODED_REPEATS: Final[tuple[tuple[int, str], ...]] = (
    (ENCODED_MAX_CHARS - 4, "AA=="),
    (ENCODED_MAX_CHARS - 4, "AAA="),
    (ENCODED_MAX_CHARS, ""),
)

UNICODE_TABLES: Final[tuple[tuple[str, Callable[[str], bool]], ...]] = (
    ("PYTHON_SPACE", str.isspace),
    (
        "CONTROL_OR_FORMAT",
        lambda character: unicodedata.category(character) in {"Cc", "Cf"},
    ),
    ("PRINTABLE", str.isprintable),
    ("WORD", lambda character: re.fullmatch(r"\w", character) is not None),
    ("DECIMAL_DIGIT", lambda character: re.fullmatch(r"\d", character) is not None),
)


def url_outcome(value: str) -> dict[str, object]:
    try:
        return {"input": value, "canonical": canonical_url(value)}
    except UnsafeUrl as refusal:
        return {"input": value, "refusal": str(refusal)}


def urlsplit_outcome(value: str) -> dict[str, object]:
    try:
        parsed = urlsplit(value)
        return {
            "input": value,
            "hostname": parsed.hostname,
            "port": parsed.port,
            "username": parsed.username,
        }
    except ValueError:
        return {"input": value, "refused": True}


def data_path_outcome(text: str) -> dict[str, object]:
    try:
        steps = parse_path(text)
    except ValueError as error:
        return {"text": text, "error": str(error)}
    return {
        "text": text,
        "steps": [
            {"index": str(step)} if isinstance(step, int) else {"key": step}
            for step in steps
        ],
        "formatted": format_path(steps),
    }


def build_layout(root: Path) -> None:
    for entry in LAYOUT:
        path = root / str(entry["path"])
        kind = entry["kind"]
        if kind == "file":
            path.write_bytes(bytes.fromhex(str(entry["content_hex"])))
        elif kind == "directory":
            path.mkdir()
        elif kind == "symlink":
            path.symlink_to(str(entry["target"]))
        elif kind == "fifo":
            os.mkfifo(path)
        elif kind == "sparse":
            with path.open("wb") as file:
                file.truncate(int(str(entry["size"])))
        else:
            raise AssertionError(kind)


def upload_outcome(root: Path, typed: str) -> dict[str, object]:
    resolved_root = os.path.realpath(root)
    try:
        upload = read_upload(f"{root}/{typed}")
    except ValueError as error:
        return {"typed": typed, "error": str(error)}
    return {
        "typed": typed,
        "name": upload["name"],
        "path": os.path.relpath(upload["path"], resolved_root),
        "content": upload["content"],
    }


def wire_outcome(change: dict[str, object]) -> dict[str, object]:
    return {"change": change, "accepted": is_upload({**WIRE_VALID, **change})}


def decode_outcome(content: str) -> dict[str, object]:
    try:
        decoded = decode_upload({"name": "a.png", "content": content})
    except ValueError as error:
        return {"error": str(error)}
    return {"decoded_hex": decoded.content.hex()}


def repeated_decode_outcome(repeat: int, suffix: str) -> dict[str, object]:
    try:
        decoded = decode_upload({"name": "a.png", "content": "A" * repeat + suffix})
    except ValueError as error:
        return {"error": str(error)}
    return {"decoded_length": len(decoded.content)}


def ranges(predicate: Callable[[str], bool]) -> Iterator[tuple[int, int]]:
    start: int | None = None
    for code_point in range(LAST_CODE_POINT + 2):
        inside = code_point <= LAST_CODE_POINT and predicate(chr(code_point))
        if inside and start is None:
            start = code_point
        elif not inside and start is not None:
            yield start, code_point - 1
            start = None


def decimal_ranges() -> list[tuple[int, int]]:
    found = list(ranges(UNICODE_TABLES[-1][1]))
    for first, last in found:
        values = [unicodedata.decimal(chr(point)) for point in range(first, last + 1)]
        if values != [value % 10 for value in range(len(values))]:
            raise AssertionError(f"decimal digits {first:x}..{last:x} skip a value")
    return found


def rust_tables() -> str:
    lines: list[str] = []
    for name, predicate in UNICODE_TABLES:
        found = decimal_ranges() if name == "DECIMAL_DIGIT" else list(ranges(predicate))
        lines.append(f"pub(crate) const {name}: &[(u32, u32)] = &[")
        lines.extend(f"    (0x{first:04x}, 0x{last:04x})," for first, last in found)
        lines.append("];")
    return "\n".join(lines) + "\n"


def canonical_vectors() -> list[dict[str, object]]:
    inputs = [*REFUSED, *ACCEPTED, *ACCEPTED.values(), *EDGE_URLS]
    return [url_outcome(value) for value in dict.fromkeys(inputs)]


def web_address_vectors() -> dict[str, object]:
    canonical = canonical_vectors()
    accepted = [str(entry["canonical"]) for entry in canonical if "canonical" in entry]
    split = [*URLSPLIT_INPUTS, *accepted]
    return {
        "canonical": canonical,
        "urlsplit": [urlsplit_outcome(value) for value in dict.fromkeys(split)],
    }


def data_path_vectors() -> dict[str, object]:
    return {"paths": [data_path_outcome(text) for text in DATA_PATH_TEXTS]}


def upload_vectors() -> dict[str, object]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        build_layout(root)
        read = [upload_outcome(root, typed) for typed in TYPED_UPLOADS]
    return {
        "max_bytes": UPLOAD_MAX_BYTES,
        "max_name_bytes": UPLOAD_MAX_NAME_BYTES,
        "layout": list(LAYOUT),
        "read": read,
        "wire_valid": WIRE_VALID,
        "wire": [wire_outcome(change) for change in WIRE_CHANGES],
        "wire_content_lengths": [
            {
                "length": length,
                "accepted": is_upload({**WIRE_VALID, "content": "A" * length}),
            }
            for length in WIRE_LENGTHS
        ],
        "decode": [
            {"content": content, **decode_outcome(content)}
            for content in DECODED_CONTENTS
        ],
        "decode_repeats": [
            {
                "repeat": repeat,
                "suffix": suffix,
                **repeated_decode_outcome(repeat, suffix),
            }
            for repeat, suffix in DECODED_REPEATS
        ],
    }


def rendered(vectors: object) -> str:
    return json.dumps(vectors, indent=2) + "\n"


def recorded() -> dict[Path, str]:
    return {
        WEB_ADDRESSES_PATH: rendered(web_address_vectors()),
        DATA_PATHS_PATH: rendered(data_path_vectors()),
        UPLOADS_PATH: rendered(upload_vectors()),
        UNICODE_TABLES_PATH: rust_tables(),
    }


class ValueVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_python_produces(self) -> None:
        files = recorded()
        if os.environ.get(WRITE_VARIABLE) == "1":
            FIXTURES.mkdir(exist_ok=True)
            for path, text in files.items():
                path.write_text(text, encoding="utf-8")
        for path, text in files.items():
            with self.subTest(path=path.name):
                self.assertEqual(
                    text,
                    path.read_text(encoding="utf-8"),
                    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run "
                    "python -m unittest tests.test_values_vectors",
                )

    def test_every_refusal_reason_is_covered(self) -> None:
        reasons = {
            entry["refusal"] for entry in canonical_vectors() if "refusal" in entry
        }
        self.assertEqual(set(REFUSED.values()), reasons)

    def test_the_urlsplit_inputs_keep_an_ascii_authority(self) -> None:
        for value in URLSPLIT_INPUTS:
            with self.subTest(value=value):
                self.assertTrue(value.isascii())


if __name__ == "__main__":
    unittest.main()
