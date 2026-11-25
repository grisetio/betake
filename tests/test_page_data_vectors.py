from __future__ import annotations

import asyncio
import json
import os
import re
import unittest
import warnings
from collections.abc import Awaitable, Callable, Iterator, Mapping, Sequence
from pathlib import Path
from typing import cast

from betake.data_paths import format_path, parse_path
from betake.driver import (
    DriverEmbeddedScript,
    DriverJsonResponse,
    DriverMetaTag,
    EmbeddedDataKind,
)
from betake.page_content import (
    compact_text,
    content_window,
    find_passages,
    page_text,
    parse_article,
    quiet_ms,
    shows_main_text,
    text_matcher,
)
from betake.page_data import (
    DATA_MATCH_LIMIT,
    DataLookupError,
    embedded_sources,
    is_json_type,
    is_secret_name,
    meta_sources,
    redacted_json,
    render_data,
    response_sources,
    safe_url,
)
from betake.response_bodies import ResponseBodies
from tests.page_data_unicode import TABLES_PATH, rendered_tables

FIXTURES = Path(__file__).resolve().parents[1] / "fixtures" / "page-data"
WRITE_VARIABLE = "BETAKE_WRITE_PAGE_DATA_VECTORS"
REWRITE = (
    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
    "unittest tests.test_page_data_vectors"
)
JWT = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.c2lnbmF0dXJl"
LONG = 100_000
SHALLOW = 100
DEEP = 5_000
DEEPER = 20_000
PATTERN_DEEP = 2_000
INTEGER_DIGIT_LIMIT = 4300

PRICES = {
    "car": "Atlas GT",
    "trims": [
        {"id": "standard", "name": "Standard Range", "price": 41900},
        {"id": "long-range", "name": "Long Range", "price": 48900},
    ],
    "paints": [{"id": "ember", "name": "Ember Red", "hex": "#c0262d", "price": 1500}],
}
BROKER_SENTINEL = "trim-sentinel-7c41d2"
BROKER_META = "https://shop.test/meta-sentinel-58d1.pdf"


def has_surrogate(text: str) -> bool:
    return any(0xD800 <= ord(character) <= 0xDFFF for character in text)


def text(value: str) -> object:
    if has_surrogate(value):
        return {"surrogatepass_hex": value.encode("utf-8", "surrogatepass").hex()}
    return value


def blob(value: bytes) -> object:
    try:
        decoded = value.decode("utf-8")
    except UnicodeDecodeError:
        return {"hex": value.hex()}
    return {"hex": value.hex()} if has_surrogate(decoded) else decoded


def plain(value: str) -> str:
    assert not has_surrogate(value), value
    return value


DECLARED_TYPES: tuple[str | None, ...] = (
    None,
    "",
    "application/json",
    "application/json; charset=utf-8",
    "Text/JSON",
    "APPLICATION/X-JSON",
    "application/vnd.api+json",
    "application/ld+json",
    "application/ld+JSON",
    "application/problem+json; charset=utf-8",
    "application/+json",
    " application/json ",
    "\tapplication/json\t;",
    "\u00a0application/json",
    "\x1capplication/json",
    "\u200bapplication/json",
    "application/json;",
    "application/jsonx",
    "application/json-seq",
    "text/json;q=1",
    "image/svg+json",
    "text/html",
    "text/plain",
    "text/javascript",
    "applicatıon/json",
    "APPLİCATION/JSON",
)

SECRET_NAMES: tuple[str, ...] = (
    "token",
    "Token",
    "TOKEN",
    "accessToken",
    "x-csrf-token",
    "X_XSRF_TOKEN",
    "csrfmiddlewaretoken",
    "__RequestVerificationToken",
    "authorization",
    "Proxy-Authorization",
    "cookie",
    "Set-Cookie",
    "set_cookie",
    "cookies",
    "auth",
    "Auth",
    "AUTH",
    "a-u-t-h",
    "author",
    "oauth",
    "session",
    "Session",
    "sessionId",
    "session_id",
    "PHPSESSID",
    "sid",
    "SID",
    "s.i.d",
    "sids",
    "otp",
    "pin",
    "PIN",
    "pin_code",
    "spin",
    "apikey",
    "api-key",
    "api_key",
    "x-api-key",
    "apiKey",
    "accessKey",
    "access_key_id",
    "private_key",
    "client_secret",
    "passwd",
    "password",
    "PassWord",
    "credentials",
    "X-Amz-Credential",
    "signature",
    "jwt",
    "bearer",
    "key",
    "keys",
    "sig",
    "code",
    "monkey",
    "zipCode",
    "id",
    "",
    "to\u212aen",
    "s\u0130d",
    "\u017fid",
    "ＴＯＫＥＮ",
    "tok\u00e9n",
    "to\u200bken",
    "t-o-k-e-n",
    "t\u043eken",
    "\u03a3id",
    "a" * LONG + "token",
    "\ud800token",
    "to\udc00ken",
)

REDACTED_BODIES: tuple[tuple[str, bytes], ...] = (
    (
        "secret-fields-at-any-depth",
        json.dumps(
            {
                "user": {
                    "name": "Ada",
                    "accessToken": "abc",
                    "session": {"id": 7},
                    "password": "pw",
                },
                "items": [{"csrf_token": "x", "price": 3}],
                "Set-Cookie": "sid=1",
                "authorization": "Bearer q",
                "api_key": "k",
                "refresh_token": None,
            }
        ).encode(),
    ),
    ("jwt-under-any-key", json.dumps({"value": JWT}).encode()),
    (
        "ordinary-fields",
        json.dumps(
            {"zipCode": "5003", "keys": [1], "monkey": "m", "author": "A"}
        ).encode(),
    ),
    (
        "header-names-in-any-case",
        (
            b'{"AUTHORIZATION":"a","Cookie":"b","set-cookie":"c","X-CSRF-Token":"d",'
            b'"x-xsrf-token":"e","Proxy-Authorization":"f","X-Api-Key":"g"}'
        ),
    ),
    (
        "header-list-looks-like-headers",
        (
            b'{"headers":[{"name":"Authorization","value":"Bearer abc"},'
            b'{"name":"Cookie","value":"sid=1"}]}'
        ),
    ),
    (
        "header-map-of-secret-names",
        b'{"headers":{"Authorization":"Bearer abc","Cookie":"a=b","Accept":"*/*"}}',
    ),
    ("json-text-inside-a-string", b'{"body":"{\\"token\\":\\"abc\\"}"}'),
    ("duplicate-secret-key-last-wins", b'{"token":"a","name":"n","token":null}'),
    ("duplicate-secret-key-null-then-value", b'{"token":null,"token":"s"}'),
    ("duplicate-ordinary-key-keeps-first-place", b'{"a":1,"b":2,"a":3}'),
    (
        "secret-values-of-every-type",
        (
            b'{"token":{"nested":1},"secret":[1,2],"pin":false,"otp":0,"sid":"",'
            b'"auth":1.5,"session":null}'
        ),
    ),
    ("secret-list-values", b'{"Set-Cookie":["a=1","b=2"]}'),
    (
        "jwt-variants",
        json.dumps(
            [
                "eyJabcdefgh.abcdefgh.",
                "eyJabcdefg.abcdefgh.x",
                "eyJ" + "é" * 8 + "." + "²" * 8 + ".z",
                "eyJabcdefgh.abcd\u0301efgh.x",
                JWT + "\n",
                " " + JWT,
                "eyJ-_-_-_-_.________.-",
                "EYJabcdefgh.abcdefgh.x",
                JWT.replace(".", "_"),
            ]
        ).encode(),
    ),
    ("jwt-as-a-key-is-kept", json.dumps({JWT: 1}).encode()),
    ("long-secret-value", json.dumps({"token": "x" * LONG}).encode()),
    ("long-ordinary-value", json.dumps({"note": "y" * LONG}).encode()),
    ("long-secret-name", json.dumps({"a" * LONG + "Token": "v"}).encode()),
    (
        "non-ascii-names",
        json.dumps(
            {
                "to\u212aen": "kelvin",
                "s\u0130d": "dotted",
                "\u017fid": "long-s",
                "ＴＯＫＥＮ": "fullwidth",
                "t\u043eken": "cyrillic",
                "to\u200bken": "zero-width",
                "pässword": "umlaut",
            },
            ensure_ascii=False,
        ).encode(),
    ),
    ("escaped-surrogate-in-secret-key", b'{"\\ud800token":"v"}'),
    ("escaped-surrogate-in-value", b'{"a":"\\ud800"}'),
    ("escaped-surrogate-pair", b'{"a":"\\ud83d\\ude00"}'),
    ("encoded-surrogate-bytes", b'{"a":"\xed\xa0\x80"}'),
    ("non-ascii-kept-raw", '{"a":"é😀\u2028\x7f"}'.encode()),
    ("control-escapes", b'{"a":"\\u0000\\u001f\\b\\f\\n\\r\\t\\"\\\\\\/"}'),
    ("raw-control-character", b'{"a":"\t"}'),
    (
        "numbers",
        (
            b'{"a":1.0,"b":1e16,"c":-0.0,"d":0.1,"e":1e-7,"f":-0,'
            b'"g":123456789012345678901234567890,"h":1.5e300,"i":1E2,"j":5e-324}'
        ),
    ),
    ("float-overflow", b'{"a":1e400}'),
    ("nan", b'{"a":NaN}'),
    ("infinity", b'{"a":-Infinity}'),
    ("integer-at-digit-limit", b"[" + b"9" * INTEGER_DIGIT_LIMIT + b"]"),
    ("integer-over-digit-limit", b"[" + b"9" * (INTEGER_DIGIT_LIMIT + 1) + b"]"),
    ("whitespace", b' \t\n\r{ "a" : [ 1 , 2 ] }\r\n '),
    ("unicode-whitespace", '\u00a0{"a":1}'.encode()),
    ("top-level-scalar", b"1"),
    ("top-level-null", b"null"),
    ("top-level-jwt", json.dumps(JWT).encode()),
    ("empty", b""),
    ("trailing-data", b"{}x"),
    ("two-values", b"{} {}"),
    ("leading-zero", b"[01]"),
    ("single-quotes", b"{'a':1}"),
    ("trailing-comma", b"[1,]"),
    ("utf8-bom", b'\xef\xbb\xbf{"token":"a"}'),
    ("utf16-le-bom", '{"token":"a","b":"é"}'.encode("utf-16")),
    ("utf16-be", '{"token":"a"}'.encode("utf-16-be")),
    ("utf16-le", '{"token":"a"}'.encode("utf-16-le")),
    ("utf32-bom", '{"token":"a"}'.encode("utf-32")),
    ("utf32-be", '{"token":"a"}'.encode("utf-32-be")),
    ("utf32-le", '{"token":"a"}'.encode("utf-32-le")),
    ("utf16-two-bytes", "7".encode("utf-16-le")),
    ("utf16-odd-length", '{"a":1}'.encode("utf-16-le")[:-1]),
    ("utf16-lone-surrogate", b'[\x00"\x00\x00\xd8"\x00]\x00'),
    ("invalid-utf8", b'{"a":"\xff"}'),
    ("overlong-utf8", b'{"a":"\xc0\x80"}'),
    ("nested-shallow", b"[" * SHALLOW + b"]" * SHALLOW),
    ("nested-deep", b"[" * DEEP + b"]" * DEEP),
    ("nested-deeper", b"[" * DEEPER + b"]" * DEEPER),
)

SAFE_URLS: tuple[str, ...] = (
    (
        "https://user:pass@api.test:8443/v1/prices?model=gt&access_token=s3"
        "&key=k&X-Amz-Signature=abc#frag"
    ),
    "https://a.test/p",
    "HTTPS://API.Test/P?A=1",
    "https://a.test:99999/",
    "https://a.test:abc/",
    "https://a.test:/x",
    "https://a.test:０/",
    "https://a.test:٨٠/",
    "https://a.test:+80/",
    "https://a.test:0080/",
    "https://a.test:0/",
    "https://:80/",
    "http://[::1]:8080/x?token=1",
    "http://[::1",
    "http://::1]/",
    "http://[v1.x]/",
    "http://[vz.x]/",
    "http://[1.2.3.4]/",
    "http://[fe80::1%25eth0]/",
    "http://[FE80::1%25ETH0]/",
    "http://[::ffff:1.2.3.4]/",
    "http://[::ffff:01.2.3.4]/",
    "http://[1:2:3:4:5:6:7:8]/",
    "http://[1:2:3:4:5:6:7:8:9]/",
    "http://[1::2::3]/",
    "http://[:1:2:3:4:5:6:7]/",
    "http://[12345::]/",
    "http://[::]/",
    "http://[x]/",
    "http://a[::1]/",
    "http://[::1]x/",
    "http://u@[::1]:80/",
    "https://a.test/?a=1&&b=2&c&d=&=e&token",
    "https://a.test/?q=a+b&tok%65n=x",
    "https://a.test/?a=1;token=2",
    (
        "https://a.test/?%74oken=x&TOKEN=y&Key=z&sig=1&code=2&CODE=3&keys=4"
        "&api_key=5&X-Amz-Credential=6&x-goog-signature=7&id=8"
    ),
    "https://a.test/?a=%zz%&b=%f&c=%",
    "https://a.test/?a=%ff&b=%e2%82&c=%E2%82%AC",
    "https://a.test/?ä=ö&€=ü",
    "https://a.test/?a=b=c&=&==",
    "https://a.test/?a=~-._!*'()",
    "https://a.test/p#token=1",
    "https://a.test/p?#x",
    "//a.test/p?x=1",
    "a.test/p?token=1",
    "",
    "mailto:x@y.test?subject=token&body=b",
    "data:application/json,{}",
    "about:blank",
    "javascript:alert(1)",
    "https://u:p@ss@h.test/",
    "https://BÜCHER.de/",
    "https://ΑΣ.test/",
    "https://a\u2100b.test/",
    "https://ａ.test/",
    "https://a\uff0fb.test/",
    "  https://a.test/",
    "\x00\x1f https://a.test/",
    "ht\ttps://a.te\nst/p?to\rken=1",
    "https://a.test/ ",
    "1http://x",
    "http://a.test?x=1",
    "file:///etc/passwd?token=1",
    "http:path?x=1",
    "x://h/p?password=1",
    "http:////p",
    "HTTP+X://h/",
    "https://a.test/" + "p" * LONG + "?token=" + "v" * LONG,
    "https://a.test/?" + "&".join(f"k{index}={index}" for index in range(200)),
)


def response(sequence: int, value: object, url: str) -> DriverJsonResponse:
    content = json.dumps(value).encode()
    return DriverJsonResponse(sequence, url, len(content), content)


def captured(
    sequence: int, value: object, url: str = "https://a.test/p"
) -> DriverJsonResponse:
    content = redacted_json(json.dumps(value).encode())
    return DriverJsonResponse(sequence, url, len(content), content)


def script(kind: EmbeddedDataKind, name: str, body: str) -> DriverEmbeddedScript:
    return DriverEmbeddedScript(kind, name, body)


Request = Mapping[str, object]


def ask(
    source: str | None = None,
    *,
    find: str | None = None,
    path: str | None = None,
    full: bool = False,
) -> Request:
    return {"source": source, "find": find, "path": path, "full": full}


class Page:
    def __init__(
        self,
        responses: Sequence[DriverJsonResponse] = (),
        embedded: Sequence[DriverEmbeddedScript] = (),
        meta: Sequence[DriverMetaTag] = (),
        loading: int = 0,
    ) -> None:
        self.responses = tuple(responses)
        self.embedded = tuple(embedded)
        self.meta = tuple(meta)
        self.loading = loading


def listing_requests() -> list[Request]:
    return [ask()]


ROWS = [{"index": index, "label": "x" * 40} for index in range(800)]
SHAPES = {
    "many": {f"k{index}": index for index in range(13)},
    "list": [1, "two", None],
    "nested": [[{"a": 1}], {"b": 2}],
    "empty": {},
    "first-dict": [1, {"x": 1, "y": [1]}, {"z": 2}],
}
SCALARS = {
    "nothing": None,
    "yes": True,
    "no": False,
    "float": 1e16,
    "small": 1e-7,
    "negative-zero": -0.0,
    "big": 123456789012345678901234567890,
    "text": "Ember Red",
    "quote": 'say "hi"\n\ttab',
    "accent": "Café ß",
    "astral": "😀" * 130,
    "control": "a\x00b\x7f",
}
NEIGHBOURS = {
    "items": [
        {
            "price": 5,
            "zeta": 1,
            "type": "car",
            "sku": "A1",
            "label": "L",
            "title": "T",
            "name": "N",
            "id": "I",
            "nested": {"price": 6},
        },
        {
            "alpha": "a",
            "beta": "b",
            "gamma": "c",
            "delta": "d",
            "epsilon": "e",
            "price": 7,
        },
        {"price": 8, "long": "z" * 60},
    ]
}

PAGES: dict[str, tuple[Page, list[Request]]] = {
    "listing-of-responses": (
        Page(
            [
                DriverJsonResponse(
                    4, "https://a.test/options.json", 1234, json.dumps(PRICES).encode()
                ),
                DriverJsonResponse(
                    2, "https://a.test/rows", 80, b'[{"month":"May","visitors":3}]'
                ),
            ]
        ),
        [ask(), ask("r2"), ask("r4", path="$.trims[1]"), ask("r4")],
    ),
    "empty-page": (
        Page(),
        [ask(), ask(find="a"), ask("r1"), ask(path="x"), ask(find="(")],
    ),
    "still-loading": (
        Page(loading=1),
        [ask(), ask(find="a")],
    ),
    "loading-with-data": (
        Page([captured(1, {"a": 1})], loading=2),
        [ask(), ask(find="a"), ask("r1"), ask("r1", find="a"), ask(find="zzz")],
    ),
    "loading-one-with-data": (
        Page([captured(1, {"a": 1})], loading=1),
        [ask(), ask(find="a"), ask("r1")],
    ),
    "search-prices": (
        Page([captured(1, PRICES)]),
        [
            ask(find="ember|^price$"),
            ask(find="paints"),
            ask(find="EMBER"),
            ask(find="41900"),
            ask(find="(?i)long"),
            ask(find="nothing-here"),
            ask(find="a(b"),
            ask(find="a{99999999999}"),
            ask("r1", path="$.trims[1]"),
            ask("r1"),
            ask("r9"),
            ask("r1", path="trims[5]"),
            ask("r1", path="trims[0].price.x"),
            ask("r1", path="$.car[0]"),
            ask("r1", path="$.trims.0"),
            ask("r1", path='$["trims"]["0"]'),
            ask(path="trims"),
            ask("r1", path="trims", find="x"),
            ask(path="trims", find="x"),
            ask("r1", path="$.trims[x]"),
            ask("r1", path="$..trims"),
            ask("r1", path='$["\\x41"]'),
            ask("r1", path='$["\\u12"]'),
            ask("r1", path='$["a\tb"]'),
            ask("r1", path="  $.car  "),
            ask("r1", path=""),
            ask("r1", path="$"),
        ],
    ),
    "two-sources": (
        Page([captured(1, {"a": 1}), captured(2, {"b": "kettle"})]),
        [
            ask("r2", find="kett"),
            ask("r1", find="kett"),
            ask(find="kett"),
            ask(find="it's"),
            ask(find="both ' and \""),
            ask(find="tab\there\x00\u200b\u00e9\U0001f600"),
        ],
    ),
    "match-limit": (
        Page(
            [captured(1, [{"price": index} for index in range(DATA_MATCH_LIMIT + 5)])]
        ),
        [ask(find="price"), ask(find="price", full=True), ask("r1", find="price")],
    ),
    "match-limit-exact": (
        Page([captured(1, [{"price": index} for index in range(DATA_MATCH_LIMIT)])]),
        [ask(find="price")],
    ),
    "match-limit-one-over": (
        Page(
            [captured(1, [{"price": index} for index in range(DATA_MATCH_LIMIT + 1)])]
        ),
        [ask(find="price")],
    ),
    "embedded": (
        Page(
            embedded=[
                script(
                    EmbeddedDataKind.JSON_LD,
                    "",
                    json.dumps({"@type": "Product", "name": "Kettle", "price": 30}),
                ),
                script(
                    EmbeddedDataKind.JSON,
                    "__NEXT_DATA__",
                    json.dumps({"props": {"pageProps": {"token": "t", "n": 1}}}),
                ),
                script(
                    EmbeddedDataKind.STATE,
                    "",
                    'window.__NUXT__ = {"state": {"total": 9}};\nconsole.log(1)',
                ),
                script(EmbeddedDataKind.STATE, "", "__X__ = f(1)"),
                script(EmbeddedDataKind.JSON, "broken", "{"),
            ]
        ),
        [ask(), ask("p1"), ask("p2"), ask("p3"), ask("p4"), ask(find="token")],
    ),
    "state-assignments": (
        Page(
            embedded=[
                script(EmbeddedDataKind.STATE, "", "self . __A__=1"),
                script(
                    EmbeddedDataKind.STATE, "", " \n globalThis.__B__ =\t[1,2] trailing"
                ),
                script(EmbeddedDataKind.STATE, "", "__a__b__ = {}"),
                script(EmbeddedDataKind.STATE, "", '__X__\u00a0=\u3000"s"'),
                script(EmbeddedDataKind.STATE, "", "window.__C__ = \u00a0{}"),
                script(EmbeddedDataKind.STATE, "", "document.__D__ = 1"),
                script(EmbeddedDataKind.STATE, "", "__E_ = 1"),
                script(EmbeddedDataKind.STATE, "", "___ = 1"),
                script(EmbeddedDataKind.STATE, "", "__é__ = 1"),
                script(EmbeddedDataKind.STATE, "", "__F__ == 1"),
                script(EmbeddedDataKind.STATE, "", "__G__ = NaN"),
                script(EmbeddedDataKind.STATE, "", "__H__ = 1e400"),
                script(EmbeddedDataKind.STATE, "", "window__I__ = 1"),
                script(EmbeddedDataKind.STATE, "", "window.__J__"),
                script(EmbeddedDataKind.STATE, "", "__K__ = [" + "[" * DEEP),
                script(EmbeddedDataKind.STATE, "", "__L__ = 01"),
                script(EmbeddedDataKind.STATE, "", "\ufeff__M__ = 1"),
            ]
        ),
        [ask(), ask("p4"), ask("p11"), ask("p12"), ask(find="nan"), ask(find="inf")],
    ),
    "json-ld-labels": (
        Page(
            embedded=[
                script(EmbeddedDataKind.JSON_LD, "", '{"@type":["Product","Thing"]}'),
                script(EmbeddedDataKind.JSON_LD, "", '{"@type":""}'),
                script(EmbeddedDataKind.JSON_LD, "", '{"@graph":[]}'),
                script(EmbeddedDataKind.JSON_LD, "", '{"@type":"","@graph":[]}'),
                script(EmbeddedDataKind.JSON_LD, "", "[]"),
                script(EmbeddedDataKind.JSON_LD, "", '"x"'),
                script(EmbeddedDataKind.JSON_LD, "", json.dumps({"@type": "T" * 50})),
                script(EmbeddedDataKind.JSON_LD, "", json.dumps({"@type": "é" * 50})),
                script(
                    EmbeddedDataKind.JSON_LD,
                    "",
                    '{"@type":[1,null,true,1.5,{"a":[1,"b"]},"s",["x"],1e16,-0.0,'
                    'NaN,"it\'s","\\n"]}',
                ),
                script(EmbeddedDataKind.JSON_LD, "", '{"@type":[]}'),
                script(EmbeddedDataKind.JSON_LD, "", '{"@type":1}'),
                script(EmbeddedDataKind.JSON_LD, "", '{"@type":"\\ud800x"}'),
                script(EmbeddedDataKind.JSON_LD, "", '{"@type":["\\ud800"]}'),
                script(EmbeddedDataKind.JSON, "", "{}"),
                script(EmbeddedDataKind.JSON, "app", "[1]"),
                script(EmbeddedDataKind.JSON, "", "  [1]  "),
                script(EmbeddedDataKind.JSON, "", "\ufeff[1]"),
                script(EmbeddedDataKind.JSON, "", "[1] x"),
                script(EmbeddedDataKind.JSON, "", "[" * SHALLOW + "]" * SHALLOW),
                script(EmbeddedDataKind.JSON, "", "[" * DEEP + "]" * DEEP),
                script(EmbeddedDataKind.JSON, "", "[" * DEEPER + "]" * DEEPER),
            ]
        ),
        [ask(), ask("p9"), ask("p12"), ask("p13"), ask(find="\\ud800")],
    ),
    "embedded-values": (
        Page(
            embedded=[
                script(EmbeddedDataKind.JSON, "values", json.dumps(SCALARS)),
                script(EmbeddedDataKind.JSON, "shapes", json.dumps(SHAPES)),
                script(EmbeddedDataKind.JSON, "neighbours", json.dumps(NEIGHBOURS)),
                script(
                    EmbeddedDataKind.JSON,
                    "odd",
                    '{"nan":NaN,"inf":Infinity,"ninf":-Infinity,"dup":1,"dup":2,'
                    '"lone":"\\ud800","pair":"\\ud83d\\ude00","half":"\\ud83dx",'
                    '"\\ud800key":1,"a key":{"@type":"T","$ok":1,"a\\"b":2,"é":3,'
                    '"aé":4,"a٣":5,"":6,"0":7,"_":8,"a-b":9,"\\n":10},'
                    '"jwt":"' + JWT + '","Cookie":"c","x":[' + "1" * 30 + "]}",
                ),
            ]
        ),
        [
            ask(),
            ask("p1"),
            ask("p2"),
            ask("p3"),
            ask("p4"),
            ask(find="."),
            ask(find=".", full=True),
            ask(find="price"),
            ask(find="true"),
            ask(find="none"),
            ask(find="null"),
            ask(find="1e"),
            ask(find="ss"),
            ask(find="SS"),
            ask(find="😀"),
            ask(find="nan"),
            ask(find="key"),
            ask(find="@type"),
            ask(find="redacted"),
            ask("p4", path='$["a key"]'),
            ask("p4", path='$["a key"]["@type"]'),
            ask("p4", path='$["a key"].$ok'),
            ask("p4", path='$["a key"]["a\\"b"]'),
            ask("p4", path='$["a key"]["é"]'),
            ask("p4", path='$["a key"].aé'),
            ask("p4", path='$["a key"].a٣'),
            ask("p4", path='$["a key"][""]'),
            ask("p4", path='$["a key"]["0"]'),
            ask("p4", path='$["a key"]["0"].x'),
            ask("p4", path='$["a key"]["\\n"]'),
            ask("p4", path='$["a key"]["\\n"][0]'),
            ask("p4", path='$["\\ud800key"]'),
            ask("p4", path='$["\\ud800key"].x'),
            ask("p4", path='$["\\ud83d\\ude00"]'),
            ask("p4", path="$.lone"),
            ask("p4", path="$.pair"),
            ask("p4", path="$.dup"),
            ask("p4", path="$.x"),
            ask("p4", path="$.x[01]"),
            ask("p4", path="$.x[0]"),
            ask("p4", path="$.é"),
            ask("p4", path="nan"),
            ask("p2", path="$.empty"),
            ask("p2", path="$.nested"),
            ask("p1", path="$.astral"),
            ask("p1", path="$.quote"),
        ],
    ),
    "meta": (
        Page(
            meta=[
                DriverMetaTag("citation_title", "Tidewater"),
                DriverMetaTag("citation_author", "Mara Lindqvist"),
                DriverMetaTag("citation_author", "Jonas Ekholm"),
                DriverMetaTag("citation_pdf_url", "https://a.test/t.pdf"),
                DriverMetaTag("csrf-token", "csrf-sentinel"),
            ]
        ),
        [
            ask(),
            ask("m1", path="citation_pdf_url"),
            ask(find="pdf"),
            ask("m1"),
            ask("m1", path="citation_author[1]"),
        ],
    ),
    "meta-adversarial": (
        Page(
            meta=[
                DriverMetaTag("", "empty"),
                DriverMetaTag("x", "1"),
                DriverMetaTag("x", "2"),
                DriverMetaTag("x", "3"),
                DriverMetaTag("Set-Cookie", "a"),
                DriverMetaTag("Set-Cookie", "b"),
                DriverMetaTag("description", JWT),
                DriverMetaTag("é", "ü" * 50),
                DriverMetaTag("TOKEN", ""),
            ]
        ),
        [ask(), ask("m1"), ask(find="1"), ask(find="ü")],
    ),
    "broker": (
        Page(
            [
                response(
                    3,
                    {"trims": [{"id": "lr", "name": BROKER_SENTINEL, "price": 48900}]},
                    "https://shop.test/api/prices",
                )
            ],
            [
                script(
                    EmbeddedDataKind.JSON_LD,
                    "",
                    json.dumps({"@type": "Product", "name": "Atlas"}),
                )
            ],
            [DriverMetaTag("citation_pdf_url", BROKER_META)],
        ),
        [
            ask(),
            ask(find="price"),
            ask("r3", path="$.trims[0].price"),
            ask(find=BROKER_SENTINEL),
            ask("r3"),
            ask("m1", path="citation_pdf_url"),
        ],
    ),
    "long-source": (
        Page([response(1, ROWS, "https://shop.test/rows")]),
        [ask(), ask("r1", path="$[799]")],
    ),
    "responses": (
        Page(
            [
                DriverJsonResponse(9, "https://a.test/9", 3, b"[9]"),
                DriverJsonResponse(5, "https://a.test/bad", 4, b"{bad"),
                DriverJsonResponse(5, "https://a.test/5a", 3, b"[5]"),
                DriverJsonResponse(5, "https://a.test/5b", 4, b"[55]"),
                DriverJsonResponse(
                    1, "https://a.test/utf16", 10, "[1]".encode("utf-16")
                ),
                DriverJsonResponse(2, "https://a.test/bom", 6, b"\xef\xbb\xbf[2]"),
                DriverJsonResponse(3, "https://a.test/latin", 3, b'["\xe9"]'),
                DriverJsonResponse(
                    4, "https://a.test/surrogate", 3, b'["\xed\xa0\x80"]'
                ),
                DriverJsonResponse(6, "https://a.test/nan", 5, b"[NaN]"),
                DriverJsonResponse(7, "", 0, b"7"),
                DriverJsonResponse(8, "https://a.test/é", 999, b'"s"'),
                DriverJsonResponse(10, "https://a.test/10", 1000, b"{}"),
                DriverJsonResponse(11, "https://a.test/11", 1050, b"[]"),
                DriverJsonResponse(12, "https://a.test/12", 1250, b"[]"),
                DriverJsonResponse(13, "https://a.test/13", 999_999, b"[]"),
                DriverJsonResponse(14, "https://a.test/14", 1_000_000, b"[]"),
                DriverJsonResponse(15, "https://a.test/15", 1_250_000, b"[]"),
                DriverJsonResponse(16, "https://a.test/16", 2_450_000, b"[]"),
                DriverJsonResponse(17, "https://a.test/17", 9_999_999_999, b"[]"),
            ]
        ),
        [ask(), ask("r5"), ask("r4"), ask("r6"), ask(find="5")],
    ),
}

SIZES: tuple[int, ...] = (
    *range(950, 1050),
    *range(1000, 30_000, 50),
    *range(999_000, 1_001_000, 50),
    *range(1_000_000, 3_000_000, 50_000),
    1_234_567_891,
)

PATTERNS: tuple[str, ...] = (
    "",
    "price",
    "PRICE",
    "Pri",
    "ß",
    "SS",
    "ss",
    "straße",
    "STRASSE",
    "ǅ",
    "ǆ",
    "ﬁ",
    "FI",
    "K",
    "\u212a",
    "ſ",
    "S",
    "İ",
    "i",
    "ı",
    "I",
    "Σ",
    "ς",
    "µ",
    "Μ",
    "ẞ",
    "ΐ",
    "ᾳ",
    "ᾼ",
    "Ω",
    "é",
    "É",
    "😀",
    "𐐀",
    "𐐨",
    "a(b",
    "(",
    ")",
    "[",
    "]",
    "{",
    "}",
    "a{",
    "a{1",
    "a{,2}",
    "a{,}",
    "a{2,1}",
    "a{1,2}b",
    "x{}",
    "{1}",
    "*",
    "+a",
    "?",
    "a**",
    "a*?",
    "a*+a",
    "a++",
    "a?+b",
    "a{2}+",
    "a{2}{3}",
    "^",
    "$",
    "^$",
    "^price$",
    "price$",
    "\\Aprice\\Z",
    "\\bprice\\b",
    "\\Bric\\B",
    "\\B",
    "\\b",
    "\\d+",
    "\\D",
    "\\s",
    "\\S+",
    "\\w+",
    "\\W",
    "[a-z]+",
    "[^a-z]",
    "[]]",
    "[]a]",
    "[^]]",
    "[a-]",
    "[-a]",
    "[\\d-z]",
    "[z-a]",
    "[\\w]",
    "[\\b]",
    "[a\\W]",
    "[\\W]",
    "[k]",
    "[s]",
    "[a-z]",
    "[À-Ý]",
    "[𐐀-𐐏]",
    "[\\ud800-\\udfff]",
    "[[a]",
    "[",
    "[^",
    "[a",
    "\\",
    "\\x41",
    "\\x4",
    "\\x4g",
    "\\u00e9",
    "\\u00E9",
    "\\ud800",
    "\\U0001F600",
    "\\U00110000",
    "\\N{NOT A NAME}",
    "\\N",
    "\\0",
    "\\07",
    "\\101",
    "\\400",
    "\\1",
    "\\8",
    "(a)\\1",
    "(a)\\2",
    "(a)\\01",
    "(?P<n>a)(?P=n)",
    "(?P<n>a)(?P=m)",
    "(?P<1>a)",
    "(?P<é>a)",
    "(?P<n>a)(?P<n>b)",
    "(?P=n)",
    "(?P<n>a|(?P=n))",
    "(?P<>a)",
    "(?P<n",
    "(?P=)",
    "(?:a|b)+",
    "(?#comment)price",
    "(?#unterminated",
    "(?=price)p",
    "(?!price)p",
    "(?<=a)b",
    "(?<!a)b",
    "(?<=a+)b",
    "(?<=ab|cd)e",
    "(?<=a|bc)d",
    "(?<=a{2})b",
    "(?<=a{1,2})b",
    "(?<=(a))b",
    "(a)(?<=\\1)b",
    "(?<=\\b)a",
    "(?>a+)a",
    "(?i)price",
    "(?-i:Price)",
    "(?i:P)rice",
    "a(?i)b",
    "a|(?i)b",
    "(?x) p r i c e",
    "(?x)p # comment",
    "(?x)[ ]a",
    "(?x)a\\ b",
    "(?s).",
    "(?m)^b",
    "(?m)a$",
    "(?a)\\w+",
    "(?a)k",
    "(?u)\\w",
    "(?L)a",
    "(?au)a",
    "(?a)(?u)a",
    "(?u)(?a)a",
    "(?-a:b)",
    "(?i-i:a)",
    "(?q)",
    "(?",
    "(?P",
    "(?Px)",
    "(?<",
    "(?<x",
    "(?(1)a|b)",
    "(a)?(?(1)b|c)",
    "(a)?(?(1)b|c|d)",
    "(?(0)a)",
    "(?(x)a)",
    "(?P<n>a)(?(n)b)",
    "(a)(?(1)b)",
    "a|",
    "|",
    "a||b",
    ")",
    "a)",
    "(a",
    "((((a))))",
    ".",
    ".*",
    "a.c",
    "\\.",
    "\\-",
    "\\q",
    "\\é",
    "\\ ",
    "\\#",
    "\\/",
    "\\\\",
    "price|total",
    "ember|^price$",
    "area 6[0-9]+|gross PRODUCT",
    "Population (2025)",
    "Population (20",
    "• City 3,477,497",
    "(a*)*b",
    "(a|)*b",
    "(?:)*",
    "(?:a?)+?b",
    "a{4294967294}",
    "(ab){4294967294}",
    "a{4294967295}",
    "a{99999999999}",
    "(" * 100 + "a" + ")" * 100,
    "(" * PATTERN_DEEP + ")" * PATTERN_DEEP,
)

TEXTS: tuple[str, ...] = (
    "price",
    "Price",
    "PRICE",
    "pric",
    "the price is 41900",
    "price\n",
    "x\nprice",
    "price\nx",
    "",
    " ",
    "\n",
    "Straße",
    "STRASSE",
    "ǅ",
    "ǆ",
    "Ǆ",
    "ﬁ",
    "fi",
    "K",
    "k",
    "\u212a",
    "ſ",
    "s",
    "İ",
    "i",
    "ı",
    "I",
    "Σ",
    "σ",
    "ς",
    "µ",
    "μ",
    "ẞ",
    "ß",
    "ΐ",
    "ᾳ",
    "ᾼ",
    "Ω",
    "ω",
    "é",
    "É",
    "e\u0301",
    "😀",
    "𐐀",
    "𐐨",
    "a(b",
    "a{",
    "a{1",
    "x{}",
    "aaa",
    "aA",
    "aaab",
    "ab",
    "abc",
    "b",
    "cd",
    "ce",
    "abe",
    "bcd",
    "ember",
    "Ember Red",
    "Area 604 km2",
    "Gross product",
    "Population (2025)",
    "• City 3,477,497",
    "٣",
    "²",
    "\u0301",
    "\x1c",
    "\u200b",
    "\x85",
    "\u00a0",
    "\r",
    "a\x00b",
    "\ud800",
    "\udfff\ud800",
    "x\ud83d\ude00y",
    "a b",
    "A B",
    "{",
    "-",
    "]",
    "\\",
    "_",
    "$ok",
    "1e+16",
    "NaN",
    "true",
    "Aa",
    "—",
)

SPLIT_LINES = "a\nb\rc\r\nd\x0be\x0cf\x1cg\x1dh\x1ei\x85j\u2028k\u2029l"
PAGE = (
    "# Madrid\n"
    "Intro line\n"
    "## Demographics\n"
    "Area 604 km2\n"
    "Population (2025)\n"
    "• City 3,477,497\n"
    "• Metro 6,125,583\n"
    "Filler one\n"
    "Filler two\n"
    "Filler three\n"
    "Filler four\n"
    "## Economy\n"
    "Gross product\n"
    "Tourism grew, as did the population of visitors"
)
PASSAGES: tuple[tuple[str, str, int], ...] = (
    (PAGE, "POPULATION (", 1),
    (PAGE, "population", 1),
    (PAGE, "3,477", 2),
    ("Releases\n\nPick a version\n\n158.0\n\n158.0.1\n157.0", "pick", 2),
    (PAGE, "area 6[0-9]+|gross PRODUCT", 0),
    (PAGE, "Population (2025)", 0),
    (PAGE, "• City 3,477,497", 0),
    (PAGE, "Population (20", 0),
    (PAGE, "absent", 2),
    (PAGE, "e", 0),
    (PAGE, "e", 100),
    (PAGE, "^#", 0),
    (PAGE, "Filler", 3),
    (SPLIT_LINES, "[a-l]", 0),
    (SPLIT_LINES, "f", 1),
    ("x\n \u00a0\n\x1c\ny", "y", 1),
    ("# h\nbody", "h", 0),
    ("#a\n#b\nc\nd\ne\nf", "f", 0),
    ("ß\nSS", "ss", 0),
    ("\ud800\na", "a", 1),
    ("", "", 0),
    ("a\n\nb", "", 0),
)
COMPACTED: tuple[str, ...] = (
    "\n\na   \n\n\n\n\nb\nc  \n\n",
    "a\r\n\r\n\r\n\r\nb",
    "a\u2028\u2028\u2028b",
    "a \u00a0\n\x1c\n\n\nb\u3000",
    "\u00a0\u00a0",
    "",
    "x\n\n\ny\n\nz",
    "\ud800 \n\n\n\nb",
)
WINDOWS: tuple[tuple[str, int, int], ...] = (
    ("hello", 0, 100),
    ("a✓b", 2, 100),
    ("abc", 99, 100),
    ("a✓b", 1, 100),
    ("a✓b", 0, 2),
    ("a✓b", 0, 3),
    ("a✓b", 0, 4),
    ("line 1\nline 2\nline 3", 0, 10),
    ("line 1\nline 2\nline 3", 7, 10),
    ("😀😀😀", 0, 5),
    ("😀😀😀", 1, 5),
    ("x" * 30, 0, 10),
    ("", 0, 10),
    ("abc", 0, 0),
    ("ab\ncd", 0, 2),
    ("\n\n\n", 0, 1),
)
ARTICLES: tuple[object, ...] = (
    {"title": " T ", "text": "body", "coverage": 0.5},
    {"title": "\u00a0T\x1c", "text": "b", "coverage": 1},
    {"title": "T", "text": "b", "coverage": 1e16},
    {"title": "T", "text": "b", "coverage": 123456789012345678901234567890},
    {"title": "T", "text": "b", "coverage": -0.0},
    {"title": "", "text": "", "coverage": 0},
    {"title": "T", "text": "b", "coverage": 0.1, "extra": 1},
    None,
    "x",
    {"title": "T"},
    {"title": 1, "text": "b"},
    {"title": "T", "text": "b"},
    {"title": "T", "text": "b", "coverage": True},
    {"title": "T", "text": "b", "coverage": "1"},
    {"title": "T", "text": None, "coverage": 1},
    [],
)
MEASURES: tuple[object, ...] = (
    None,
    [],
    {},
    {"text": 5, "main": 0, "complete": True},
    {"text": 5, "main": 0, "complete": False},
    {"text": 5, "main": 0},
    {"text": 5, "main": 1, "complete": True},
    {"text": 0, "main": 0, "complete": True},
    {"text": True, "main": 0, "complete": True},
    {"text": 5, "main": False, "complete": True},
    {"text": 5.0, "main": 0, "complete": True},
    {"text": 5, "main": 0, "complete": 1},
    {"main": 3},
    {"main": -1},
    {"main": True},
    {"main": 2.0},
    {"changed": True, "loadedMs": 50},
    {"loading": True},
    {"changed": 1, "loadedMs": 7},
    {"loadedMs": 0},
    {"loadedMs": -1},
    {"loadedMs": 12.5},
    {"loadedMs": True},
    {"loadedMs": 123456789012345678901234567890},
    {"changed": False, "loading": False, "loadedMs": 3},
)
PAGE_TEXTS: tuple[str, ...] = ("", " \n\u00a0", "\x1c", "body")
PATHS: tuple[str, ...] = (
    "$",
    "",
    "  ",
    '$.trims[1]["a key"]["@type"].$ok',
    "trims[0]",
    "$.trims[x]",
    "a.b",
    ".a",
    "[0]",
    "$[0]",
    "$a",
    "a",
    "é",
    "$.é",
    "$.aé",
    "$.a٣",
    "$.a²",
    '$["\\u00e9"]',
    '$["\\ud800"]',
    '$["\\ud83d\\ude00"]',
    '$["\\ud83d\\u0041"]',
    '$["\\ude00\\ud83d"]',
    '$["\\ud83dx"]',
    '$["a\\"b"]',
    '$["\\/\\b\\f\\n\\r\\t\\\\"]',
    '$["unterminated]',
    "$[01]",
    "$[ 1]",
    "$[-1]",
    "$[٣]",
    "$.a.",
    "$..a",
    "$['a']",
    '$["a"]x',
    "\t$.a\n",
    "\u00a0$.a\x1c",
    "$.$a$",
    "$._",
    "$.a-b",
    '$["\\x41"]',
    '$["\\u12"]',
    '$["\\u12g4"]',
    '$["\\ud83d\\u12"]',
    '$["a\tb"]',
    '$["a\nb"]',
    '$["\\a"]',
    "$[99999999999999999999999]",
    "it's",
    'quote"s',
    "both'\"",
    "\x00\x7f\u200b\U000e0001",
)
REPRS: tuple[str, ...] = (
    "",
    "a",
    "it's",
    'say "hi"',
    "both ' and \"",
    "back\\slash",
    "\t\n\r\x00\x07\x1b\x7f\x80\x9f\xa0\xad",
    "é😀\u200b\u2028\U000e0001\U0010ffff",
    "\ud800",
    "\udfff",
    "\u0378",
    "\ue000",
)

Steps = list[dict[str, object]]
BODY_SCRIPTS: dict[str, tuple[dict[str, int], Steps]] = {}


def body_script(
    name: str, limits: dict[str, int] | None = None
) -> Callable[[Callable[[], Steps]], None]:
    def register(build: Callable[[], Steps]) -> None:
        BODY_SCRIPTS[name] = (limits or {}, build())

    return register


def json_body(value: object) -> str:
    return json.dumps(value, separators=(",", ":"))


def responded(
    page: str,
    request: str,
    url: str,
    body: str | bytes | None,
    *,
    declared: str | None = "application/json",
    length: int | None = None,
    navigation: bool = False,
    held: bool = False,
) -> dict[str, object]:
    return {
        "op": "responded",
        "page": page,
        "request": request,
        "url": url,
        "declared": declared,
        "length": length,
        "navigation": navigation,
        "body": None
        if body is None
        else blob(body.encode() if isinstance(body, str) else body),
        "held": held,
    }


def op(name: str, **fields: object) -> dict[str, object]:
    return {"op": name, **fields}


@body_script("kept-in-arrival-order-without-headers")
def _kept_in_order() -> Steps:
    return [
        responded("A", "q1", "https://a.test/1", json_body({"a": 1})),
        responded("A", "q2", "https://a.test/page", "<html>", declared="text/html"),
        responded(
            "A",
            "q3",
            "https://a.test/2?token=abc",
            json_body({"b": 2, "id_token": "t"}),
            declared="application/problem+json; charset=utf-8",
        ),
        op("settle"),
        op("observe", page="A"),
    ]


@body_script("too-large-or-not-json", {"max_body_bytes": 16})
def _too_large() -> Steps:
    return [
        responded("A", "q1", "https://a.test/big", json_body([1]), length=17),
        responded("A", "q2", "https://a.test/exact", json_body([1]), length=16),
        responded("A", "q3", "https://a.test/negative", json_body([2]), length=-5),
        responded("A", "q4", "https://a.test/long", json_body([1] * 9)),
        responded("A", "q5", "https://a.test/fits", json_body([1] * 8)),
        responded("A", "q6", "https://a.test/bad", "{nope"),
        responded("A", "q7", "https://a.test/none", None),
        responded("A", "q8", "https://a.test/nan", "[NaN]"),
        responded("A", "q9", "https://a.test/u", '["\\ud800"]'),
        responded("A", "q10", "https://a.test/t", '{"a":1}', declared=None),
        op("settle"),
        op("observe", page="A"),
    ]


@body_script("entry-bound", {"max_entries": 2})
def _entry_bound() -> Steps:
    return [
        *(
            responded("A", f"q{index}", f"https://a.test/{index}", f"[{index}]")
            for index in range(4)
        ),
        op("settle"),
        op("observe", page="A"),
    ]


@body_script("byte-bound", {"max_bytes": 14})
def _byte_bound() -> Steps:
    return [
        *(
            responded("A", f"q{value}", "https://a.test/", json_body([value]))
            for value in ("aaaa", "bbbb", "cc")
        ),
        op("settle"),
        op("observe", page="A"),
        responded("A", "big", "https://a.test/big", json_body(["x" * 20])),
        op("settle"),
        op("observe", page="A"),
        responded("A", "exact", "https://a.test/exact", json_body(["x" * 10])),
        op("settle"),
        op("observe", page="A"),
    ]


@body_script("tabs-bounded-separately", {"max_entries": 1})
def _tabs_separately() -> Steps:
    return [
        responded("A", "q1", "https://a.test/", "[1]"),
        responded("B", "q1", "https://b.test/", "[2]"),
        op("settle"),
        op("observe", page="A"),
        op("observe", page="B"),
    ]


@body_script("new-document-drops-old-bodies")
def _new_document() -> Steps:
    return [
        responded("A", "old", "https://a.test/old", "[1]"),
        op("settle"),
        responded("A", "late", "https://a.test/late", "[2]", held=True),
        responded("A", "doc", "https://a.test/doc.json", "[3]", navigation=True),
        op("navigated", page="A"),
        op("observe", page="A"),
        op("release", page="A", request="late"),
        responded("A", "new", "https://a.test/new", "[4]"),
        op("settle"),
        op("observe", page="A"),
    ]


@body_script("navigation-without-new-document-keeps-bodies")
def _no_new_document() -> Steps:
    return [
        responded("A", "q1", "https://a.test/1", "[1]"),
        op("navigated", page="A"),
        responded("A", "q2", "https://ads.test/frame", "[2]"),
        op("navigated", page="A"),
        op("settle"),
        op("observe", page="A"),
    ]


@body_script("navigation-response-that-is-not-json")
def _html_navigation() -> Steps:
    return [
        op("started", page="A", request="early"),
        responded("A", "q1", "https://a.test/1", "[1]"),
        op("settle"),
        responded(
            "A",
            "doc",
            "https://a.test/next",
            "<p>",
            declared="text/html",
            navigation=True,
        ),
        op("started", page="A", request="later"),
        op("navigated", page="A"),
        op("observe", page="A"),
        op("navigated", page="A"),
        op("observe", page="A"),
    ]


@body_script("closing-the-tab-drops-bodies-and-reads")
def _forget() -> Steps:
    return [
        responded("A", "q1", "https://a.test/1", "[1]"),
        op("settle"),
        responded("A", "q2", "https://a.test/2", "[2]", held=True),
        op("started", page="A", request="q3"),
        op("observe", page="A"),
        op("forget", page="A"),
        op("release", page="A", request="q2"),
        op("settle"),
        op("observe", page="A"),
        responded("A", "q4", "https://a.test/4", "[4]"),
        op("settle"),
        op("observe", page="A"),
    ]


@body_script("reset-drops-every-tab")
def _reset() -> Steps:
    return [
        responded("A", "q1", "https://a.test/", "[1]"),
        responded("B", "q1", "https://b.test/", "[2]"),
        op("settle"),
        responded("B", "q2", "https://b.test/2", "[3]", held=True),
        op("started", page="A", request="q9"),
        op("reset"),
        op("release", page="B", request="q2"),
        op("settle"),
        op("observe", page="A"),
        op("observe", page="B"),
    ]


@body_script("concurrent-reads-bounded", {"max_reading": 2})
def _reading_bound() -> Steps:
    return [
        *(
            responded(
                "A", f"q{index}", f"https://a.test/{index}", f"[{index}]", held=True
            )
            for index in range(4)
        ),
        op("observe", page="A"),
        *(op("release", page="A", request=f"q{index}") for index in range(4)),
        op("settle"),
        op("observe", page="A"),
        responded("A", "q5", "https://a.test/5", "[5]"),
        op("settle"),
        op("observe", page="A"),
    ]


@body_script("requests-in-flight-are-counted")
def _in_flight() -> Steps:
    return [
        op("started", page="A", request="q1"),
        op("started", page="A", request="q2"),
        op("started", page="B", request="q1"),
        op("observe", page="A"),
        op("request_ended", page="A", request="q2"),
        op("request_ended", page="A", request="nobody"),
        op("request_ended", page="C", request="q1"),
        op("observe", page="A"),
        responded("A", "q1", "https://a.test/late", "[1]", held=True),
        op("observe", page="A"),
        op("release", page="A", request="q1"),
        op("settle"),
        op("observe", page="A"),
        op("observe", page="B"),
        op("observe", page="C"),
    ]


@body_script("a-failed-body-read-is-dropped")
def _failed() -> Steps:
    return [
        responded("A", "q1", "https://a.test/1", None, held=True),
        op("observe", page="A"),
        op("release", page="A", request="q1"),
        op("settle"),
        op("observe", page="A"),
    ]


@body_script("a-new-document-stops-counting-old-requests")
def _old_requests() -> Steps:
    return [
        op("started", page="A", request="q1"),
        op("started", page="B", request="q1"),
        responded(
            "A",
            "nav",
            "https://a.test/next",
            "<p>",
            declared="text/html",
            navigation=True,
        ),
        op("navigated", page="A"),
        op("started", page="A", request="q2"),
        op("observe", page="A"),
        op("observe", page="B"),
        op("forget", page="B"),
        op("reset"),
        op("observe", page="A"),
        op("observe", page="B"),
    ]


@body_script("restarted-request-keeps-its-newest-start")
def _restarted() -> Steps:
    return [
        op("started", page="A", request="q1"),
        responded(
            "A",
            "nav",
            "https://a.test/next",
            "<p>",
            declared="text/html",
            navigation=True,
        ),
        op("started", page="A", request="q1"),
        op("navigated", page="A"),
        op("observe", page="A"),
    ]


@body_script("urls-are-made-safe-and-bodies-redacted")
def _safe() -> Steps:
    return [
        responded(
            "A",
            "q1",
            "https://user:pw@a.test:443/x?access_token=s3&q=1#frag",
            json_body({"password": "pw", "items": [{"Cookie": "c"}], "v": JWT}),
        ),
        responded("A", "q2", "https://a.test:99999/x", "[1]"),
        responded("A", "q3", "https://a.test/é?ü=ö", '{"é":"ü"}'),
        op("settle"),
        op("observe", page="A"),
    ]


class FakeResponse:
    def __init__(self, body: bytes | None) -> None:
        self.body_bytes = body
        self.release = asyncio.Event()
        self.done = asyncio.Event()
        self.reading = False

    async def body(self) -> bytes:
        await self.release.wait()
        if self.body_bytes is None:
            raise ConnectionError
        return self.body_bytes


class ObservedBodies(ResponseBodies):
    def __init__(self, **limits: int) -> None:
        super().__init__(fresh_document_s=0.0, **limits)
        self.owners: dict[Callable[[], Awaitable[object]], FakeResponse] = {}

    def _expect_body(
        self,
        page: object,
        sequence: int,
        url: str,
        declared: object,
        length: object,
        body: Callable[[], Awaitable[object]],
    ) -> None:
        before = set(self._reading.get(page, ()))
        super()._expect_body(page, sequence, url, declared, length, body)
        response = self.owners[body]
        for task in set(self._reading.get(page, ())) - before:
            response.reading = True
            task.add_done_callback(lambda _: response.done.set())


def body_bytes(value: object) -> bytes | None:
    if value is None:
        return None
    if isinstance(value, str):
        return value.encode()
    return bytes.fromhex(cast("dict[str, str]", value)["hex"])


async def run_body_script(limits: dict[str, int], steps: Steps) -> Steps:
    bodies = ObservedBodies(**limits)
    pending: dict[tuple[str, str], tuple[FakeResponse, bool]] = {}
    recorded: Steps = []
    for step in steps:
        name = step["op"]
        page = cast("str", step.get("page", ""))
        request = cast("str", step.get("request", ""))
        result = dict(step)
        if name == "responded":
            response = FakeResponse(body_bytes(step["body"]))
            bodies.owners[response.body] = response
            bodies.responded(
                page,
                request,
                url=cast("str", step["url"]),
                declared=cast("str | None", step["declared"]),
                length=cast("int | None", step["length"]),
                body=response.body,
                navigation=step["navigation"] is True,
            )
            result["reads"] = response.reading
            if response.reading:
                pending[page, request] = (response, step["held"] is True)
        elif name == "release":
            if (page, request) in pending:
                response, _ = pending[page, request]
                pending[page, request] = (response, False)
        elif name == "settle":
            for key, (response, held) in list(pending.items()):
                if not held:
                    del pending[key]
                    response.release.set()
                    await response.done.wait()
        elif name == "started":
            bodies.started(page, request)
        elif name == "request_ended":
            bodies.request_ended(page, request)
        elif name == "navigated":
            bodies.navigated(page)
        elif name == "forget":
            bodies.forget(page)
            for key in [key for key in pending if key[0] == page]:
                del pending[key]
        elif name == "reset":
            bodies.reset()
            pending.clear()
        elif name == "observe":
            kept = await bodies.captured(page, 0.0)
            result["loading"] = bodies.loading(page)
            result["kept_bytes"] = bodies.kept_bytes(page)
            result["captured"] = [
                {
                    "sequence": item.sequence,
                    "url": item.url,
                    "size": item.size,
                    "content": blob(item.content),
                }
                for item in kept
            ]
        recorded.append(result)
    bodies.reset()
    await asyncio.sleep(0)
    return recorded


def outcome(call: Callable[[], str]) -> dict[str, object]:
    try:
        return {"content": text(call())}
    except DataLookupError as error:
        return {"error": "lookup", "message": text(str(error))}
    except OverflowError:
        return {"error": "pattern_too_large"}
    except RecursionError:
        return {"error": "pattern_too_deep"}
    except ValueError as error:
        return {"error": "path", "message": text(str(error))}


def page_vector(
    name: str, page: Page, requests: Sequence[Request]
) -> dict[str, object]:
    sources = [
        *response_sources(page.responses),
        *embedded_sources(page.embedded),
        *meta_sources(page.meta),
    ]
    return {
        "name": name,
        "page": {
            "responses": [
                {
                    "sequence": item.sequence,
                    "url": plain(item.url),
                    "size": item.size,
                    "content": blob(item.content),
                }
                for item in page.responses
            ],
            "embedded": [
                {
                    "kind": item.kind.value,
                    "name": plain(item.name),
                    "text": plain(item.text),
                }
                for item in page.embedded
            ],
            "meta": [
                {"name": plain(item.name), "content": plain(item.content)}
                for item in page.meta
            ],
            "loading": page.loading,
        },
        "sources": [
            {
                "id": source.id,
                "kind": source.kind.value,
                "label": text(source.label),
                "size": source.size,
            }
            for source in sources
        ],
        "requests": [
            {
                **request,
                **outcome(
                    lambda request=request: render_data(
                        sources,
                        source_id=cast("str | None", request["source"]),
                        find=cast("str | None", request["find"]),
                        path=cast("str | None", request["path"]),
                        full=request["full"] is True,
                        loading=page.loading,
                    )
                ),
            }
            for request in requests
        ],
    }


def matcher_vector(pattern: str) -> dict[str, object]:
    try:
        re.compile(pattern, re.IGNORECASE)
    except re.error:
        kind = "literal"
    except OverflowError:
        return {"pattern": pattern, "outcome": "pattern_too_large"}
    except RecursionError:
        return {"pattern": pattern, "outcome": "pattern_too_deep"}
    except ValueError:
        return {"pattern": pattern, "outcome": "incompatible_flags"}
    else:
        kind = "expression"
    matches = text_matcher(pattern)
    return {
        "pattern": pattern,
        "outcome": kind,
        "matches": "".join("1" if matches(line) else "0" for line in TEXTS),
    }


def path_vector(path: str) -> dict[str, object]:
    try:
        steps = parse_path(path)
    except ValueError as error:
        return {"path": plain(path), "error": text(str(error))}
    return {
        "path": plain(path),
        "steps": [step if isinstance(step, int) else text(step) for step in steps],
        "formatted": text(format_path(steps)),
    }


def window_vector(content: str, start: int, limit: int) -> dict[str, object]:
    window = content_window(content, start, limit)
    return {
        "text": content,
        "start": start,
        "limit": limit,
        "content": window.content,
        "begin": window.start,
        "end": window.end,
        "total_bytes": window.total_bytes,
        "truncated": window.truncated,
    }


def article_vector(raw: object) -> dict[str, object]:
    article = parse_article(raw)
    return {
        "raw": raw,
        "article": None
        if article is None
        else {
            "title": article.title,
            "text": article.text,
            "coverage": article.coverage,
        },
    }


def content_vectors() -> dict[str, object]:
    return {
        "passages": [
            {
                "text": text(page),
                "pattern": pattern,
                "context": context,
                "passages": text((found := find_passages(page, pattern, context)).text),
                "matches": found.matches,
            }
            for page, pattern, context in PASSAGES
        ],
        "compact": [
            {"text": text(value), "compact": text(compact_text(value))}
            for value in COMPACTED
        ],
        "windows": [window_vector(*window) for window in WINDOWS],
        "articles": [article_vector(raw) for raw in ARTICLES],
        "page_texts": [
            {
                "text": value,
                "measured": measured,
                "page_text": None
                if (kind := page_text(value, measured)) is None
                else kind.value,
            }
            for value in PAGE_TEXTS
            for measured in MEASURES
        ],
        "shows_main_text": [
            {"measured": measured, "shows": shows_main_text(measured)}
            for measured in MEASURES
        ],
        "quiet_ms": [
            {"measured": measured, "quiet_ms": quiet_ms(measured)}
            for measured in MEASURES
        ],
    }


def redaction_vectors() -> dict[str, object]:
    def redacted(body: bytes) -> object:
        try:
            return blob(redacted_json(body))
        except (ValueError, RecursionError):
            return None

    return {
        "json_types": [
            {"declared": declared, "json": is_json_type(declared)}
            for declared in DECLARED_TYPES
        ],
        "secret_names": [
            {"name": text(name), "secret": is_secret_name(name)}
            for name in SECRET_NAMES
        ],
        "redacted_json": [
            {"name": name, "body": blob(body), "content": redacted(body)}
            for name, body in REDACTED_BODIES
        ],
        "safe_urls": [{"url": plain(url), "safe": safe_url(url)} for url in SAFE_URLS],
    }


def data_vectors() -> dict[str, object]:
    sized = response_sources(
        [DriverJsonResponse(index, "u", size, b"1") for index, size in enumerate(SIZES)]
    )
    sizes = render_data(sized, source_id=None, find=None, path=None, full=False)
    return {
        "pages": [
            page_vector(name, page, requests)
            for name, (page, requests) in PAGES.items()
        ],
        "sizes": [
            {"size": size, "shown": line.split(" ", 3)[3].rsplit(":", 1)[0]}
            for size, line in zip(SIZES, sizes.splitlines(), strict=True)
        ],
        "paths": [path_vector(path) for path in PATHS],
        "reprs": [{"text": text(value), "repr": text(repr(value))} for value in REPRS],
    }


def matcher_vectors() -> dict[str, object]:
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", FutureWarning)
        return {
            "texts": [text(line) for line in TEXTS],
            "patterns": [matcher_vector(pattern) for pattern in PATTERNS],
        }


def body_vectors() -> dict[str, object]:
    return {
        "scripts": [
            {
                "name": name,
                "limits": limits,
                "steps": asyncio.run(run_body_script(limits, steps)),
            }
            for name, (limits, steps) in BODY_SCRIPTS.items()
        ]
    }


VECTOR_FILES: dict[str, Callable[[], dict[str, object]]] = {
    "redaction.json": redaction_vectors,
    "data.json": data_vectors,
    "matchers.json": matcher_vectors,
    "content.json": content_vectors,
    "response-bodies.json": body_vectors,
}


def rendered(build: Callable[[], dict[str, object]]) -> str:
    return json.dumps(build(), indent=1) + "\n"


def recorded() -> Iterator[tuple[Path, str]]:
    for name, build in VECTOR_FILES.items():
        yield FIXTURES / name, rendered(build)
    yield TABLES_PATH, rendered_tables()


class PageDataVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_modules_produce(self) -> None:
        for path, content in recorded():
            if os.environ.get(WRITE_VARIABLE) == "1":
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(content, encoding="utf-8")
            with self.subTest(path=path.name):
                self.assertEqual(content, path.read_text(encoding="utf-8"), REWRITE)

    def test_names_are_unique(self) -> None:
        for names in (
            list(PAGES),
            [name for name, _ in REDACTED_BODIES],
            list(BODY_SCRIPTS),
        ):
            self.assertEqual(len(names), len(set(names)))

    def test_every_page_request_and_matcher_outcome_is_covered(self) -> None:
        outcomes = {
            cast("str", request.get("error", "content"))
            for page in cast("list[dict[str, object]]", data_vectors()["pages"])
            for request in cast("list[dict[str, object]]", page["requests"])
        }
        self.assertEqual({"content", "lookup", "path", "pattern_too_large"}, outcomes)
        self.assertEqual(
            {
                "expression",
                "literal",
                "pattern_too_large",
                "pattern_too_deep",
                "incompatible_flags",
            },
            {
                cast("str", vector["outcome"])
                for vector in cast(
                    "list[dict[str, object]]", matcher_vectors()["patterns"]
                )
            },
        )


if __name__ == "__main__":
    unittest.main()
