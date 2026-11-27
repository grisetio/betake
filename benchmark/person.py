from __future__ import annotations

import queue
import re
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from enum import StrEnum
from types import TracebackType
from typing import Final, Protocol, Self

from benchmark.fixtures import FixtureSite, Visit
from benchmark.handoff_viewer import (
    REPLY_SECONDS,
    ScriptedViewer,
    ViewerReader,
    http_request,
)
from benchmark.mail_fixtures import (
    MAIL_PASSWORD,
    MAIL_PATH,
    MAIL_SESSION_COOKIE,
    PASSWORD_BOX,
)

VIEW_ASSETS: Final = ("", "viewer.js", "viewer.css")
VIEW_LINK: Final = re.compile(r"http://127\.0\.0\.1:[0-9]+/h/[A-Za-z0-9_-]+/")
ESCAPED_SLASH: Final = "\\/"
LINK_POLL_SECONDS: Final = 0.2
FIRST_FRAME_SECONDS: Final = 20.0
SIGNED_IN_SECONDS: Final = 20.0
LOOK_SECONDS: Final = 1.0
KEY_GAP_SECONDS: Final = 0.05
SIGN_IN_ATTEMPTS: Final = 2
SITE_POLL_SECONDS: Final = 0.05


class Attendance(StrEnum):
    SIGNED_IN = "signed_in"
    GAVE_UP = "gave_up"
    VIEW_REFUSED = "view_refused"
    NO_FRAME = "no_frame"


class Person(Protocol):
    def attend(self, viewer: ScriptedViewer, site: FixtureSite) -> Attendance: ...


def click(viewer: ScriptedViewer, point: tuple[int, int], clicks: int = 1) -> None:
    x, y = point
    viewer.send(
        {"type": "moves", "points": [{"x": x, "y": y, "t": time.monotonic() * 1000}]}
    )
    for count in range(1, clicks + 1):
        for kind in ("down", "up"):
            viewer.send(
                {"type": kind, "x": x, "y": y, "button": "left", "clicks": count}
            )


def press(viewer: ScriptedViewer, key: str) -> None:
    viewer.send({"type": "keydown", "key": key})
    viewer.send({"type": "keyup", "key": key})


def type_keys(viewer: ScriptedViewer, text: str) -> None:
    for character in text:
        press(viewer, character)
        time.sleep(KEY_GAP_SECONDS)


def signed_in(visit: Visit) -> bool:
    return (
        visit.method == "GET"
        and visit.path == MAIL_PATH
        and MAIL_SESSION_COOKIE in visit.cookies
    )


def wait_for_visit(
    site: FixtureSite,
    matches: Callable[[Visit], bool],
    since: int,
    timeout: float,
) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if any(matches(visit) for visit in site.visit_log()[since:]):
            return True
        time.sleep(SITE_POLL_SECONDS)
    return False


@dataclass(frozen=True)
class MailboxPerson:
    password: str = MAIL_PASSWORD
    signed_in_seconds: float = SIGNED_IN_SECONDS

    def attend(self, viewer: ScriptedViewer, site: FixtureSite) -> Attendance:
        if any(signed_in(visit) for visit in site.visit_log()):
            return Attendance.SIGNED_IN
        for _attempt in range(SIGN_IN_ATTEMPTS):
            since = len(site.visit_log())
            click(viewer, PASSWORD_BOX.centre, clicks=3)
            type_keys(viewer, self.password)
            press(viewer, "Enter")
            if wait_for_visit(site, signed_in, since, self.signed_in_seconds):
                time.sleep(LOOK_SECONDS)
                return Attendance.SIGNED_IN
        return Attendance.GAVE_UP


def open_view(url: str) -> ScriptedViewer | None:
    for asset in VIEW_ASSETS:
        if http_request(url + asset).status != 200:
            return None
    viewer = ScriptedViewer.connect(url)
    return viewer if isinstance(viewer, ScriptedViewer) else None


def view_links(text: str) -> list[str]:
    return VIEW_LINK.findall(text.replace(ESCAPED_SLASH, "/"))


def attend_once(url: str, person: Person, site: FixtureSite) -> Attendance:
    viewer = open_view(url)
    if viewer is None:
        return Attendance.VIEW_REFUSED
    with viewer:
        reader = ViewerReader(viewer)
        if reader.wait_frame(FIRST_FRAME_SECONDS) is None:
            return Attendance.NO_FRAME
        time.sleep(LOOK_SECONDS)
        attendance = person.attend(viewer, site)
    time.sleep(REPLY_SECONDS)
    return attendance


@dataclass
class Attendant:
    person: Person
    site: FixtureSite
    attended: list[Attendance] = field(default_factory=list)
    _links: queue.SimpleQueue[str] = field(default_factory=queue.SimpleQueue)
    _noticed: set[str] = field(default_factory=set)
    _stopping: threading.Event = field(default_factory=threading.Event)
    _thread: threading.Thread | None = None

    def notice(self, text: str) -> None:
        for link in view_links(text):
            if link not in self._noticed:
                self._noticed.add(link)
                self._links.put(link)

    def _watch(self) -> None:
        while not self._stopping.is_set():
            try:
                url = self._links.get(timeout=LINK_POLL_SECONDS)
            except queue.Empty:
                continue
            self.attended.append(attend_once(url, self.person, self.site))

    def __enter__(self) -> Self:
        self._thread = threading.Thread(target=self._watch, daemon=True)
        self._thread.start()
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self._stopping.set()
        if self._thread is not None:
            self._thread.join(SIGNED_IN_SECONDS * SIGN_IN_ATTEMPTS)

    def record(self) -> dict[str, object]:
        return {
            "handoffs": len(self.attended),
            "attended": [value.value for value in self.attended],
        }
