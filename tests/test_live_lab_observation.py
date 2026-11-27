from __future__ import annotations

import json
import threading
import unittest
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final, Self

from betake.driver import LoadState, ObservationLookupKind
from betake.observation import (
    ObservationFrame,
    ObservationMatch,
    ObservationNode,
    ObservationPart,
)
from tests.firefox_live_support import FirefoxCase
from tests.live_engines import engine_neutral, parallel_live

LAB_FIXTURES: Final = (
    Path(__file__).resolve().parent.parent / "fixtures" / "lab-observation"
)
PAGES: Final = LAB_FIXTURES / "pages"
FINDS: Final = LAB_FIXTURES / "finds.json"
OBSERVED: Final = LAB_FIXTURES / "observed.txt"
CROSS_ORIGIN: Final = "{cross}"
SETTLE_QUIET_MS: Final = 300
SETTLE_TIMEOUT_MS: Final = 5_000


class PageServer:
    def __init__(self) -> None:
        cross: list[str] = []

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                page = PAGES / self.path.split("?", 1)[0].lstrip("/")
                if page.parent != PAGES or page.suffix != ".html" or not page.is_file():
                    self.send_error(404)
                    return
                body = page.read_text(encoding="utf-8").replace(CROSS_ORIGIN, cross[0])
                encoded = body.encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(encoded)))
                self.end_headers()
                self.wfile.write(encoded)

            def log_message(self, format: str, *args: object) -> None:
                return None

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        port = self._server.server_address[1]
        self.origin = f"http://127.0.0.1:{port}"
        self.cross = f"http://localhost:{port}"
        cross.append(self.cross)

    def __enter__(self) -> Self:
        threading.Thread(target=self._server.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()

    def neutral(self, text: str) -> str:
        return text.replace(self.origin, "{origin}").replace(self.cross, CROSS_ORIGIN)


def quoted(text: str) -> str:
    return json.dumps(text, ensure_ascii=False)


def node_line(node: ObservationNode) -> str:
    line = node.role
    if node.name is not None:
        line += f" {quoted(node.name)}"
    if node.states:
        line += f" [{', '.join(node.states)}]"
    if node.target is not None:
        line += " ref"
    if node.interactive:
        line += " interactive"
    return line


def frame_line(frame: ObservationFrame) -> str:
    line = "frame loaded" if frame.document is not None else "frame unloaded"
    if frame.url is not None:
        line += f" {frame.url}"
    if frame.target is not None:
        line += " ref"
    return line


def part_lines(parts: tuple[ObservationPart, ...], depth: int) -> Iterator[str]:
    for part in parts:
        if isinstance(part, ObservationFrame):
            yield "  " * depth + frame_line(part)
            if part.document is not None:
                yield from part_lines(part.document.parts, depth + 1)
        else:
            yield "  " * depth + node_line(part)
            yield from part_lines(part.children, depth + 1)


def find_line(kind: str, query: str, name: str | None) -> str:
    line = f"find {kind} {quoted(query)}"
    if name is not None:
        line += f" name {quoted(name)}"
    return line


def match_line(match: ObservationMatch) -> str:
    line = f"  {match.role}"
    if match.name is not None:
        line += f" {quoted(match.name)}"
    if match.text is not None:
        line += f" text={quoted(match.text)}"
    if match.name_mismatch:
        line += " name-mismatch"
    if match.target is not None:
        line += " ref"
    return line


@parallel_live
@engine_neutral
class LabObservationTests(FirefoxCase):
    async def test_the_lab_fixture_pages_read_as_the_outline_chrome_is_held_to(
        self,
    ) -> None:
        driver = await self.started()
        pages = json.loads(FINDS.read_text(encoding="utf-8"))
        lines: list[str] = []
        with PageServer() as site:
            tab = await driver.create_tab()
            for read in pages:
                page = read["page"]
                await driver.navigate(
                    tab.tab_id,
                    f"{site.origin}/{page}",
                    wait_until=LoadState.DOM_CONTENT_LOADED,
                )
                await driver.settle(
                    tab.tab_id, quiet_ms=SETTLE_QUIET_MS, timeout_ms=SETTLE_TIMEOUT_MS
                )
                snapshot = await driver.capture(tab.tab_id)
                lines.append(f"page {page} {snapshot.url}")
                lines.extend(part_lines(snapshot.document.parts, 1))
                for kind, query, name in read["finds"]:
                    lines.append(find_line(kind, query, name))
                    matches = await driver.find(
                        tab.tab_id, ObservationLookupKind(kind), query, name=name
                    )
                    lines.extend(match_line(match) for match in matches)
            outline = site.neutral("\n".join(lines) + "\n")

        self.assertEqual(OBSERVED.read_text(encoding="utf-8"), outline)


if __name__ == "__main__":
    unittest.main()
