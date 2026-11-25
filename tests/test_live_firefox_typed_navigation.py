from __future__ import annotations

import asyncio
import dataclasses
import itertools
import json
import threading
import unittest
import zipfile
from collections.abc import Awaitable, Callable, Iterator, Mapping
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final, Self, cast

from betake.driver import DriverPageOpened, HistoryDirection, LoadState
from betake.firefox_driver import FirefoxDriver
from betake.observation import ObservationFrame, ObservationNode
from betake.protected_fs import ensure_private_directory
from tests.firefox_live_support import FirefoxCase
from tests.live_engines import Platform, engine_neutral, parallel_live, quarantined

PERSON_DIR: Final = Path(__file__).resolve().parent / "firefox_person"
PERSON_ID: Final = "person@betake.invalid"
PERSON_SERVER_PREF: Final = "betake.person.server"
COMMAND_POLL_SECONDS: Final = 1.0
COMMAND_TIMEOUT_SECONDS: Final = 60.0
TAB_OPENED_TIMEOUT_SECONDS: Final = 10.0
LOAD_POLL_SECONDS: Final = 0.05
LOAD_TIMEOUT_SECONDS: Final = 10.0
LINK_NAME: Final = "next page"
ALWAYS_SENT_HEADERS: Final = frozenset(
    {
        "sec-fetch-site",
        "sec-fetch-user",
        "sec-fetch-dest",
        "sec-fetch-mode",
        "upgrade-insecure-requests",
        "accept",
    }
)
UNCOMPARED_HEADERS: Final = frozenset({"host"})
NEW_TAB_PAGE: Final = "about:newtab"
NAVIGATION_STATE_SCRIPT: Final = """() => {
  const described = (item) => item ? { url: item.url, index: item.index } : null;
  const activation = typeof navigation === "object" && navigation
    ? navigation.activation : undefined;
  const [timing] = performance.getEntriesByType("navigation");
  return {
    readyState: document.readyState,
    url: location.href,
    historyLength: history.length,
    activation: activation === undefined ? "unsupported" : activation === null ? null : {
      navigationType: activation.navigationType,
      from: described(activation.from),
      entry: described(activation.entry),
    },
    referrer: document.referrer,
    userActivation: [navigator.userActivation.isActive, navigator.userActivation.hasBeenActive],
    timingType: timing ? timing.type : null,
  };
}"""


@dataclasses.dataclass(frozen=True)
class Step:
    kind: str
    path: str


STEPS: Final = (
    Step("open", "/a"),
    Step("navigate", "/b"),
    Step("reload", "/b"),
    Step("back", "/a"),
    Step("forward", "/b"),
    Step("ref", "/c"),
)
URL_STEPS: Final = tuple(
    step for step in STEPS if step.kind in {"open", "navigate", "ref"}
)


BUDGET_PATH: Final = "/budget"
BUDGET_START_PATH: Final = "/before-budget"
BUDGET_ATTEMPTS: Final = 300
BUDGET_SCRIPT: Final = "() => document.documentElement.dataset.budget ?? null"
BUDGET_PAGE: Final = f"""<!doctype html><title>budget</title><script>
let kept = 0;
for (let entry = 1; entry <= {BUDGET_ATTEMPTS}; entry++) {{
  history.replaceState(entry, "");
  if (history.state !== entry) break;
  kept = entry;
}}
document.documentElement.dataset.budget = String(kept);
</script>"""


def page(path: str) -> bytes:
    if path.endswith(BUDGET_PATH):
        return BUDGET_PAGE.encode()
    return (
        f'<!doctype html><title>{path}</title><p>{path}</p><a href="c">{LINK_NAME}</a>'
    ).encode()


class NavigationPages:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._requests: dict[str, list[dict[str, str]]] = {}
        pages = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                if self.path == "/favicon.ico":
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                pages.record(self.path, dict(self.headers.items()))
                body = page(self.path)
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Cache-Control", "no-store")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def origin(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}"

    def record(self, path: str, headers: Mapping[str, str]) -> None:
        with self._lock:
            self._requests.setdefault(path, []).append(
                {name.lower(): value for name, value in headers.items()}
            )

    def request_count(self, path: str) -> int:
        with self._lock:
            return len(self._requests.get(path, []))

    def requests_since(self, path: str, count: int) -> list[dict[str, str]]:
        with self._lock:
            return list(self._requests.get(path, [])[count:])

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


class Person:
    def __init__(self) -> None:
        self._pending: dict[str, object] | None = None
        self._outcomes: dict[int, dict[str, object]] = {}
        self._changed = threading.Condition()
        self._ids = itertools.count(1)
        person = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                command = person._next_command()
                if command is None:
                    self.send_response(204)
                    self.end_headers()
                    return
                body = json.dumps(command).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                person._finished(json.loads(self.rfile.read(length)))
                self.send_response(204)
                self.end_headers()

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}"

    def _next_command(self) -> dict[str, object] | None:
        with self._changed:
            self._changed.wait_for(
                lambda: self._pending is not None, COMMAND_POLL_SECONDS
            )
            return self._pending

    def _finished(self, outcome: dict[str, object]) -> None:
        with self._changed:
            if self._pending is not None and self._pending["id"] == outcome["id"]:
                self._pending = None
                self._outcomes[cast("int", outcome["id"])] = outcome
                self._changed.notify_all()

    def _perform(self, command: dict[str, object]) -> object:
        command_id = next(self._ids)
        with self._changed:
            self._pending = {"id": command_id, **command}
            self._changed.notify_all()
            if not self._changed.wait_for(
                lambda: command_id in self._outcomes, COMMAND_TIMEOUT_SECONDS
            ):
                raise AssertionError(f"the person never finished {command}")
            outcome = self._outcomes.pop(command_id)
        if "error" in outcome:
            raise AssertionError(f"{command} failed: {outcome['error']}")
        return outcome.get("value")

    async def perform(self, **command: object) -> object:
        return await asyncio.to_thread(self._perform, command)

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


def write_person_xpi(profile_dir: Path) -> None:
    extensions = profile_dir / "extensions"
    ensure_private_directory(profile_dir)
    ensure_private_directory(extensions)
    with zipfile.ZipFile(extensions / f"{PERSON_ID}.xpi", "w") as archive:
        for path in sorted(PERSON_DIR.iterdir()):
            archive.write(path, path.name)


def links(parts: tuple[ObservationNode | ObservationFrame, ...]) -> Iterator[object]:
    for part in parts:
        if isinstance(part, ObservationFrame):
            if part.document is not None:
                yield from links(part.document.parts)
            continue
        if part.role == "link" and part.name == LINK_NAME:
            yield part.target
        yield from links(part.children)


@dataclasses.dataclass(frozen=True)
class Observed:
    headers: tuple[dict[str, str], ...]
    state: dict[str, object]


Navigation = Callable[[Step, str, str | None], Awaitable[str]]


Difference = tuple[str, object, object]


class Run:
    def __init__(
        self, driver: FirefoxDriver, pages: NavigationPages, label: str
    ) -> None:
        self.driver = driver
        self.pages = pages
        self.label = label
        self.tab_id: str | None = None

    def url(self, path: str) -> str:
        return f"{self.pages.origin}/{self.label}{path}"

    def normalized(self, value: object) -> object:
        if isinstance(value, str):
            return value.replace(self.url(""), "")
        if isinstance(value, dict):
            return {
                key: self.normalized(item)
                for key, item in cast("dict[str, object]", value).items()
            }
        return value

    async def state(self, tab_id: str, url: str) -> dict[str, object]:
        loop = asyncio.get_running_loop()
        deadline = loop.time() + LOAD_TIMEOUT_SECONDS
        while True:
            state = cast(
                "dict[str, object]",
                await self.driver.run_page_script(tab_id, NAVIGATION_STATE_SCRIPT),
            )
            if state["url"] == url and state["readyState"] == "complete":
                return cast("dict[str, object]", self.normalized(state))
            if loop.time() >= deadline:
                raise AssertionError(f"{url} never finished loading: {state}")
            await asyncio.sleep(LOAD_POLL_SECONDS)

    async def observe(
        self, navigate: Navigation, steps: tuple[Step, ...]
    ) -> dict[str, Observed]:
        observed: dict[str, Observed] = {}
        for step in steps:
            url = self.url(step.path)
            path = f"/{self.label}{step.path}"
            before = self.pages.request_count(path)
            try:
                self.tab_id = await navigate(step, url, self.tab_id)
                state = await self.state(self.tab_id, url)
            except Exception as error:
                error.add_note(f"at the {step.kind} step")
                raise
            headers = tuple(
                {
                    name: cast("str", self.normalized(value))
                    for name, value in request.items()
                    if name not in UNCOMPARED_HEADERS
                }
                for request in self.pages.requests_since(path, before)
            )
            observed[step.kind] = Observed(headers, state)
        return observed


def differences(baseline: Observed, observed: Observed) -> list[Difference]:
    found: list[Difference] = []
    if len(baseline.headers) != len(observed.headers):
        found.append(("requests", len(baseline.headers), len(observed.headers)))
    for expected, actual in zip(baseline.headers, observed.headers, strict=False):
        for name in sorted(expected.keys() | actual.keys()):
            if expected.get(name) != actual.get(name):
                found.append((name, expected.get(name), actual.get(name)))
    for name in sorted(baseline.state.keys() | observed.state.keys()):
        if baseline.state.get(name) != observed.state.get(name):
            found.append((name, baseline.state.get(name), observed.state.get(name)))
    return found


@parallel_live
@engine_neutral
class FirefoxTypedNavigationTests(FirefoxCase):
    async def asyncSetUp(self) -> None:
        self.pages = NavigationPages()
        self.enterContext(self.pages)
        self.person = Person()
        self.enterContext(self.person)
        config = self.config()
        config = dataclasses.replace(
            config,
            extra_prefs={**config.extra_prefs, PERSON_SERVER_PREF: self.person.url},
        )
        write_person_xpi(config.profile_dir)
        self.driver = FirefoxDriver(config)
        self.opened: asyncio.Queue[DriverPageOpened] = asyncio.Queue()

        async def page_opened(opened: DriverPageOpened) -> None:
            await self.opened.put(opened)

        self.navigations: list[tuple[str, str]] = []
        self.driver.set_page_opened_handler(page_opened)
        self.driver.set_navigation_handler(
            lambda tab_id, url: self.navigations.append((tab_id, url))
        )
        await self.started(self.driver)

    def run_of(self, label: str) -> Run:
        return Run(self.driver, self.pages, label)

    async def baseline(self, steps: tuple[Step, ...]) -> dict[str, Observed]:
        run = self.run_of("person")

        async def navigate(step: Step, url: str, at: str | None) -> str:
            if step.kind == "open":
                await self.person.perform(action="open", url=url)
                opened = await asyncio.wait_for(
                    self.opened.get(), TAB_OPENED_TIMEOUT_SECONDS
                )
                return opened.tab.tab_id
            assert at is not None
            current = await self.driver.get_url(at)
            action = "type" if step.kind in {"navigate", "ref"} else step.kind
            await self.person.perform(action=action, at=current, url=url)
            return at

        return await run.observe(navigate, steps)

    async def driven(self) -> tuple[str | None, dict[str, Observed]]:
        run = self.run_of("driver")
        driver = self.driver

        async def navigate(step: Step, url: str, at: str | None) -> str:
            if step.kind == "open":
                return (await driver.create_tab(url)).tab_id
            assert at is not None
            if step.kind == "navigate":
                await driver.navigate(at, url, wait_until=LoadState.DOM_CONTENT_LOADED)
            elif step.kind == "reload":
                await driver.reload(at, wait_until=LoadState.DOM_CONTENT_LOADED)
            elif step.kind in {"back", "forward"}:
                await driver.traverse_history(
                    at,
                    HistoryDirection(step.kind),
                    wait_until=LoadState.DOM_CONTENT_LOADED,
                )
            else:
                captured = await driver.capture(at)
                [target] = links(captured.document.parts)
                resolved = await driver.resolve_url(at, target=target)
                self.assertEqual(url, resolved)
                await driver.navigate(
                    at, cast("str", resolved), wait_until=LoadState.DOM_CONTENT_LOADED
                )
            return at

        observed = await run.observe(navigate, STEPS)
        return run.tab_id, observed

    async def updated(self) -> dict[str, Observed]:
        run = self.run_of("update")
        driver = self.driver

        async def navigate(step: Step, url: str, at: str | None) -> str:
            tab_id = (await driver.create_tab()).tab_id if at is None else at
            current = await driver.get_url(tab_id)
            await self.person.perform(action="update", at=current, url=url)
            return tab_id

        return await run.observe(navigate, URL_STEPS)

    async def navigation_budget(
        self, label: str, navigate: Callable[[str], Awaitable[str]]
    ) -> int:
        run = self.run_of(label)
        url = run.url(BUDGET_PATH)
        tab_id = await navigate(url)
        await run.state(tab_id, url)
        return int(
            cast("str", await self.driver.run_page_script(tab_id, BUDGET_SCRIPT))
        )

    async def typed_in_a_new_tab(self, url: str) -> str:
        await self.person.perform(action="open", url=url)
        opened = await asyncio.wait_for(self.opened.get(), TAB_OPENED_TIMEOUT_SECONDS)
        return opened.tab.tab_id

    async def created_by_the_driver(self, url: str) -> str:
        return (await self.driver.create_tab(url)).tab_id

    async def navigated_by_the_driver(self, url: str) -> str:
        tab_id = (await self.driver.create_tab()).tab_id
        await self.driver.navigate(tab_id, url, wait_until=LoadState.DOM_CONTENT_LOADED)
        return tab_id

    async def updated_by_an_extension(self, url: str) -> str:
        start = url.removesuffix(BUDGET_PATH) + BUDGET_START_PATH
        tab_id = (await self.driver.create_tab(start)).tab_id
        await self.person.perform(action="update", at=start, url=url)
        return tab_id

    async def test_driver_navigations_leave_a_page_the_budget_of_a_typed_url(
        self,
    ) -> None:
        typed = await self.navigation_budget("person", self.typed_in_a_new_tab)
        created = await self.navigation_budget("open", self.created_by_the_driver)
        navigated = await self.navigation_budget(
            "navigate", self.navigated_by_the_driver
        )
        updated = await self.navigation_budget("update", self.updated_by_an_extension)

        self.assertLess(typed, BUDGET_ATTEMPTS)
        self.assertEqual(typed, created)
        self.assertEqual(typed, navigated)
        self.assertEqual(typed - 1, updated)

    @quarantined(622, Platform.LINUX)
    async def test_driver_navigations_match_the_address_bar(self) -> None:
        baseline = await self.baseline(STEPS)
        tab_id, driven = await self.driven()
        for step in STEPS:
            with self.subTest(step.kind):
                [request, *_] = baseline[step.kind].headers
                self.assertLessEqual(ALWAYS_SENT_HEADERS, request.keys())
                self.assertEqual(
                    [], differences(baseline[step.kind], driven[step.kind])
                )
        self.assertNotIn((tab_id, NEW_TAB_PAGE), self.navigations)

    async def test_tabs_update_navigations_differ_from_the_address_bar(self) -> None:
        baseline = await self.baseline(URL_STEPS)
        updated = await self.updated()
        for step in URL_STEPS:
            with self.subTest(step.kind):
                found = differences(baseline[step.kind], updated[step.kind])
                self.assertIn(("sec-fetch-site", "none", "same-origin"), found)


if __name__ == "__main__":
    unittest.main()
