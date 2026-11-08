from __future__ import annotations

import json
import random
import struct
import threading
import zlib
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from types import TracebackType
from typing import Self
from urllib.parse import urlsplit

LOOPBACK_HOST = "127.0.0.1"
PAGE_SET = ("article", "catalog", "app", "feed", "form")
FORM_PAGE = "form"
IMAGE_COUNT = 12
IMAGE_SIZE = (640, 360)
AVATAR_SIZE = (48, 48)
ARTICLE_PARAGRAPHS = 60
CATALOG_PRODUCTS = 120
APP_ROWS = 1000
FEED_ITEMS = 200
SEED = 20261030

WORDS = (
    "browser",
    "engine",
    "memory",
    "profile",
    "network",
    "request",
    "render",
    "layout",
    "script",
    "window",
    "session",
    "cookie",
    "cache",
    "image",
    "table",
    "column",
    "record",
    "field",
    "value",
    "agent",
    "search",
    "result",
    "page",
    "link",
    "button",
    "form",
    "input",
    "select",
    "option",
    "report",
    "measure",
    "sample",
    "median",
    "build",
    "release",
    "patch",
    "identity",
    "device",
    "screen",
)

ADD_BUTTON = "Add item"
NAME_FIELD = "Full name"
SEARCH_FIELD = "Search docs"
DOCS_LINK = "Read the docs"
DOCS_HREF = "/docs/start.html"


@dataclass(frozen=True)
class Response:
    status: int
    content_type: str
    body: bytes


def _png(width: int, height: int, tint: int) -> bytes:
    rows = bytearray()
    for y in range(height):
        rows.append(0)
        for x in range(width):
            rows.extend(
                (
                    (x * 255 // width + tint * 37) % 256,
                    (y * 255 // height + tint * 61) % 256,
                    ((x ^ y) + tint * 17) % 256,
                )
            )

    def chunk(kind: bytes, data: bytes) -> bytes:
        return (
            struct.pack(">I", len(data))
            + kind
            + data
            + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
        )

    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(bytes(rows), 6))
        + chunk(b"IEND", b"")
    )


def _sentence(draws: random.Random, words: int) -> str:
    text = " ".join(draws.choice(WORDS) for _ in range(words))
    return text[0].upper() + text[1:] + "."


def _layout(title: str, body: str, script: str = "") -> str:
    navigation = "".join(
        f'<a href="/{name}.html">{name.title()}</a> ' for name in PAGE_SET
    )
    return (
        "<!doctype html><html lang=en><head><meta charset=utf-8>"
        f"<title>{title}</title>"
        "<style>body{font:16px/1.5 system-ui;margin:0}header,footer{padding:12px;"
        "background:#f3f3f3}main{max-width:960px;margin:auto;padding:16px}"
        ".grid{display:grid;grid-template-columns:repeat(4,1fr);gap:12px}"
        ".card{border:1px solid #ddd;padding:8px;border-radius:6px}"
        "img{max-width:100%;height:auto}table{border-collapse:collapse;width:100%}"
        "td,th{border-bottom:1px solid #eee;padding:2px 6px}</style></head>"
        f"<body><header><nav>{navigation}</nav></header><main>{body}</main>"
        "<footer><p>Fixture site for the efficiency harness.</p></footer>"
        f"<script>{script}</script></body></html>"
    )


def _article(draws: random.Random) -> str:
    parts = ["<article><h1>Measuring a browser</h1>"]
    for index in range(ARTICLE_PARAGRAPHS):
        if index % 15 == 0:
            parts.append(
                f'<figure><img src="/img/{index % IMAGE_COUNT}.png" alt="Figure '
                f'{index}"><figcaption>{_sentence(draws, 8)}</figcaption></figure>'
            )
        if index % 10 == 0:
            parts.append(f"<h2>{_sentence(draws, 4)}</h2>")
        parts.append(f"<p>{' '.join(_sentence(draws, 18) for _ in range(4))}</p>")
    parts.append("</article>")
    return _layout("Measuring a browser", "".join(parts))


def _catalog(draws: random.Random) -> str:
    cards = "".join(
        f'<div class="card"><img src="/img/{index % IMAGE_COUNT}.png" '
        f'alt="Product {index}" loading="lazy"><h3>Product {index}</h3>'
        f"<p>{_sentence(draws, 10)}</p><p>${draws.randint(5, 500)}.00</p>"
        f'<button type="button">Add to cart</button></div>'
        for index in range(CATALOG_PRODUCTS)
    )
    filters = (
        '<form><label>Sort <select name="sort"><option>Price</option>'
        "<option>Rating</option></select></label> "
        '<label><input type="checkbox" name="stock"> In stock</label></form>'
    )
    return _layout("Catalog", f"<h1>Catalog</h1>{filters}<div class=grid>{cards}</div>")


def _app(draws: random.Random) -> str:
    rows = [
        {
            "id": index,
            "name": _sentence(draws, 3),
            "owner": draws.choice(WORDS),
            "value": draws.randint(0, 100000),
        }
        for index in range(APP_ROWS)
    ]
    data = json.dumps(rows).replace("</", "<\\/")
    script = (
        "const rows=JSON.parse(document.getElementById('rows').textContent);"
        "const body=document.querySelector('tbody');"
        "for(const r of rows){const tr=document.createElement('tr');"
        "for(const k of ['id','name','owner','value']){const td=document"
        ".createElement('td');td.textContent=r[k];tr.append(td);}body.append(tr);}"
        "const clock=document.getElementById('clock');"
        "setInterval(()=>{clock.textContent=new Date().toISOString();},1000);"
    )
    body = (
        '<h1>Dashboard</h1><p>Updated <span id="clock"></span></p>'
        f'<script id="rows" type="application/json">{data}</script>'
        "<table><thead><tr><th>ID</th><th>Name</th><th>Owner</th><th>Value</th>"
        "</tr></thead><tbody></tbody></table>"
    )
    return _layout("Dashboard", body, script)


def _feed_json(draws: random.Random) -> bytes:
    items = [
        {
            "id": index,
            "author": draws.choice(WORDS).title(),
            "avatar": f"/avatar/{index % IMAGE_COUNT}.png",
            "text": " ".join(_sentence(draws, 14) for _ in range(2)),
        }
        for index in range(FEED_ITEMS)
    ]
    return json.dumps({"items": items}).encode()


def _feed() -> str:
    script = (
        "fetch('/api/feed.json').then(r=>r.json()).then(({items})=>{"
        "const list=document.getElementById('feed');for(const i of items){"
        "const li=document.createElement('li');li.innerHTML="
        '`<img src="${i.avatar}" width=48 height=48 alt=""> <b>${i.author}</b> '
        '<p>${i.text}</p><button type="button">Reply</button>`;list.append(li);}});'
    )
    return _layout("Feed", '<h1>Feed</h1><ul id="feed"></ul>', script)


def _form() -> str:
    body = (
        "<h1>Account</h1>"
        f'<p><a href="{DOCS_HREF}">{DOCS_LINK}</a></p>'
        '<form onsubmit="return false">'
        f'<p><label>{NAME_FIELD} <input name="name" autocomplete="off"></label></p>'
        f'<p><label>{SEARCH_FIELD} <input name="q" type="search" '
        'autocomplete="off"></label></p>'
        '<p><label>Plan <select name="plan"><option>Free</option><option>Pro'
        "</option></select></label></p>"
        '<p><label><input type="checkbox" name="news"> Newsletter</label></p>'
        f'<p><button type="button" id="add">{ADD_BUTTON}</button></p>'
        '<ul id="items"></ul></form>'
    )
    script = (
        "let added=0;document.getElementById('add').addEventListener('click',()=>{"
        "added+=1;const li=document.createElement('li');"
        "li.textContent=`Item ${added}`;document.getElementById('items')"
        ".replaceChildren(li);});"
    )
    return _layout("Account", body, script)


def build_site() -> dict[str, Response]:
    draws = random.Random(SEED)
    html = "text/html; charset=utf-8"
    site: dict[str, Response] = {
        "/article.html": Response(200, html, _article(draws).encode()),
        "/catalog.html": Response(200, html, _catalog(draws).encode()),
        "/app.html": Response(200, html, _app(draws).encode()),
        "/feed.html": Response(200, html, _feed().encode()),
        "/form.html": Response(200, html, _form().encode()),
        "/api/feed.json": Response(200, "application/json", _feed_json(draws)),
        DOCS_HREF: Response(200, html, _layout("Docs", "<h1>Docs</h1>").encode()),
    }
    for index in range(IMAGE_COUNT):
        site[f"/img/{index}.png"] = Response(200, "image/png", _png(*IMAGE_SIZE, index))
        site[f"/avatar/{index}.png"] = Response(
            200, "image/png", _png(*AVATAR_SIZE, index)
        )
    return site


def _handler(
    site: Mapping[str, Response], served: list[str]
) -> Callable[..., BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: object) -> None:
            pass

        def do_GET(self) -> None:
            served.append(self.path)
            response = site.get(
                urlsplit(self.path).path,
                Response(404, "text/plain; charset=utf-8", b"not found"),
            )
            self.send_response(response.status)
            self.send_header("Content-Type", response.content_type)
            self.send_header("Content-Length", str(len(response.body)))
            self.send_header("Cache-Control", "max-age=3600")
            self.end_headers()
            self.wfile.write(response.body)

    return Handler


class LoopbackSite:
    def __init__(self) -> None:
        self.served: list[str] = []
        self._server = ThreadingHTTPServer(
            (LOOPBACK_HOST, 0), _handler(build_site(), self.served)
        )
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://{LOOPBACK_HOST}:{self._server.server_address[1]}"

    def page_url(self, name: str, instance: int | None = None) -> str:
        if name not in PAGE_SET:
            raise ValueError(f"{name!r} is not in the page set")
        query = "" if instance is None else f"?n={instance}"
        return f"{self.base_url}/{name}.html{query}"

    def tab_url(self, tab: int) -> str:
        return self.page_url(PAGE_SET[tab % len(PAGE_SET)], tab)

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)
