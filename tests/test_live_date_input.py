from __future__ import annotations

import time
import unittest
from typing import NamedTuple, cast

from betake.date_keys import SEGMENT_PARTS, SEGMENTED_TYPES, segment_keys
from tests.broker_test_support import (
    RunningBroker,
    open_command_request,
    receive_message,
)
from tests.live_engines import Platform, engine_neutral, quarantined, serial_live
from tests.live_support import LiveHarness

DATES_PAGE = "dates.html"
DEADLINE_MS = 10_000
WELL_INSIDE_SECONDS = DEADLINE_MS / 1000 / 2
REFUSED_SECONDS = 1.0
EVENT_SECONDS = 5.0
ORDER_EVENT = "order"
KEY_EVENT = "key"
FIELDS = {
    "date": ("Start date", "date", ""),
    "time": ("Start time", "time", ""),
    "meeting": ("Meeting", "datetime-local", ""),
    "due": ("Due date", "date", ' value="2024-03-09"'),
    "month": ("Billing month", "month", ""),
    "week": ("Sprint week", "week", ""),
}
ORDER_OPTIONS = {
    "date": "{year:'numeric',month:'numeric',day:'numeric'}",
    "time": "{hour:'numeric',minute:'numeric'}",
    "datetime-local": (
        "{year:'numeric',month:'numeric',day:'numeric',hour:'numeric',minute:'numeric'}"
    ),
}
DATES_DOCUMENT = (
    "<html><head><title>Fixture Dates</title></head><body>"
    '<p id="ready">dates ready</p>'
    + "".join(
        f'<p><label for="{name}">{label}</label>'
        f'<input id="{name}" type="{kind}"{extra}></p>'
        for name, (label, kind, extra) in FIELDS.items()
    )
    + '<p><button type="button">Not a field</button></p>'
    "<script>"
    "const record=parts=>{const request=new XMLHttpRequest();"
    "request.open('GET','/input-event?value='+encodeURIComponent(parts.join(' ')),"
    "false);request.send();};"
    "const orders={"
    + ",".join(f"'{kind}':{options}" for kind, options in ORDER_OPTIONS.items())
    + "};"
    "for(const field of document.querySelectorAll('input')){"
    "if(orders[field.type])record(['order',field.id,...new Intl.DateTimeFormat("
    "undefined,orders[field.type]).formatToParts(Date.now()).map(part=>part.type)]);"
    "field.addEventListener('keydown',event=>record([field.id,'key',event.key]));"
    "for(const type of ['input','change']){"
    "field.addEventListener(type,()=>record([field.id,type,field.value]));}}"
    "</script></body></html>"
)


class Entry(NamedTuple):
    field: str
    operation: str
    text: str
    value: str
    events: tuple[str, ...] = ("input", "change")


ENTRIES = (
    Entry("date", "page.type", "2026-11-02", "2026-11-02"),
    Entry("time", "page.type", "14:30", "14:30"),
    Entry("meeting", "page.type", "2026-11-02T09:05", "2026-11-02T09:05"),
    Entry("due", "page.fill", "2027-01-15", "2027-01-15"),
    Entry("month", "page.type", "2026-11", "2026-11", ("input",)),
    Entry("week", "page.type", "2026-W45", "2026-W45", ("input",)),
)


@serial_live(reason="asserts date-input reply and 1 s refusal timing")
@engine_neutral
class DateInputTests(LiveHarness, unittest.TestCase):
    def setUp(self) -> None:
        super().setUp()
        (self.root / "fixture-pages" / DATES_PAGE).write_text(
            DATES_DOCUMENT, encoding="utf-8"
        )

    @quarantined(521, Platform.DARWIN)
    def test_type_and_fill_key_each_segment_and_report_the_value(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            url = self.pages.actions_url.removesuffix("actions.html") + DATES_PAGE
            tab_id = str(self.session_result(session, "tab", "new", url)["tab_id"])
            self.session_result(session, "wait", "--text", "dates ready")
            orders = self.page_orders()

            for entry in ENTRIES:
                label, kind, _ = FIELDS[entry.field]
                with self.subTest(field=entry.field, operation=entry.operation):
                    field = self.label_ref(session, label)
                    self.pages.clear_input_events()
                    began = time.monotonic()
                    terminal = self.request(
                        session,
                        entry.operation,
                        {"tab_id": tab_id, "ref": field, "text": entry.text},
                    )
                    elapsed = time.monotonic() - began
                    self.assertEqual("succeeded", terminal["status"], terminal)
                    result = cast("dict[str, object]", terminal["result"])
                    self.assertEqual(entry.value, result.get("value"), result)
                    self.assertLess(elapsed, WELL_INSIDE_SECONDS)
                    self.assertEqual(
                        {"value": entry.value},
                        self.session_result(session, "get", "value", field),
                    )
                    for event in entry.events:
                        self.assertTrue(
                            self.pages.wait_for_input_event(
                                f"{entry.field} {event} {entry.value}", EVENT_SECONDS
                            ),
                            self.pages.input_events(),
                        )
                    if entry.operation == "page.type" and kind in SEGMENTED_TYPES:
                        self.assertEqual(
                            segment_keys(kind, entry.text, orders[entry.field]),
                            self.keys_of(entry.field),
                        )

            button = self.role_ref(session, "button", "Not a field")
            date = self.label_ref(session, "Start date")
            for ref, operation, text in (
                (button, "page.type", "2026-11-02"),
                (button, "page.fill", "2026-11-02"),
                (date, "page.type", "11/02/2026"),
                (date, "page.type", "2026-13-02"),
            ):
                with self.subTest(refused=operation, text=text):
                    self.pages.clear_input_events()
                    began = time.monotonic()
                    terminal = self.request(
                        session,
                        operation,
                        {"tab_id": tab_id, "ref": ref, "text": text},
                    )
                    elapsed = time.monotonic() - began
                    self.assertEqual("failed", terminal["status"], terminal)
                    error = cast("dict[str, object]", terminal["error"])
                    self.assertEqual("invalid_target", error["code"], error)
                    self.assertLess(elapsed, REFUSED_SECONDS)
                    self.assertEqual([], self.pages.input_events())

    def page_orders(self) -> dict[str, tuple[str, ...]]:
        orders: dict[str, tuple[str, ...]] = {}
        for event in self.pages.input_events():
            kind, name, *parts = event.split(" ")
            if kind == ORDER_EVENT:
                orders[name] = tuple(part for part in parts if part in SEGMENT_PARTS)
        segmented = {
            name for name, (_, kind, _) in FIELDS.items() if kind in SEGMENTED_TYPES
        }
        self.assertEqual(segmented, set(orders), self.pages.input_events())
        return orders

    def keys_of(self, field: str) -> str:
        prefix = f"{field} {KEY_EVENT} "
        return "".join(
            event.removeprefix(prefix)
            for event in self.pages.input_events()
            if event.startswith(prefix)
        )

    def request(
        self, session: str, operation: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        with open_command_request(
            self.root / "broker.sock",
            session=session,
            request_id=f"{operation}-{time.monotonic_ns()}",
            operation=operation,
            arguments={**arguments, "timeout_ms": DEADLINE_MS},
            timeout=DEADLINE_MS / 1000 * 3,
        ) as connection:
            accepted = receive_message(connection)
            self.assertEqual("accepted", accepted["type"], accepted)
            return receive_message(connection)

    def label_ref(self, session: str, label: str) -> str:
        return self.only_ref(
            self.session_result(session, "find", "label", label, "--json")
        )

    def role_ref(self, session: str, role: str, name: str) -> str:
        return self.only_ref(
            self.session_result(session, "find", "role", role, "--name", name)
        )

    def only_ref(self, found: dict[str, object]) -> str:
        matches = cast("list[dict[str, object]]", found["matches"])
        self.assertEqual(1, len(matches), matches)
        return "@" + str(matches[0]["ref"]).removeprefix("@")
