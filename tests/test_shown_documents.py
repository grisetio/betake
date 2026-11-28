from __future__ import annotations

import base64
import unittest
from typing import cast

from betake.driver import (
    DriverMediaBody,
    DriverShownDocument,
    ShownDocumentState,
)
from betake.firefox_data import (
    data_watch_request,
    shown_document_reply,
)
from betake.shown_documents import (
    DOCUMENT_PAGE_TYPES,
)

PDF = b"%PDF-1.4\nshown\n%%EOF\n"
URL = "https://journal.test/papers/tidewater.pdf"


def encoded(content: bytes) -> str:
    return base64.urlsafe_b64encode(content).decode()


class ShownDocumentReplyTests(unittest.TestCase):
    def test_the_browser_is_told_which_types_are_web_pages(self) -> None:
        document = cast("dict[str, object]", data_watch_request()["document"])

        self.assertEqual(sorted(DOCUMENT_PAGE_TYPES), document["pageTypes"])

    def test_kept_bytes_are_decoded_with_their_type_and_name(self) -> None:
        reply = {
            "url": URL,
            "type": "application/pdf",
            "held": {
                "page": False,
                "tooLarge": False,
                "loading": False,
                "name": "survey.pdf",
                "body": encoded(PDF),
                "type": "application/pdf",
            },
        }

        self.assertEqual(
            DriverShownDocument(
                URL,
                ShownDocumentState.KEPT,
                DriverMediaBody(PDF, "application/pdf"),
                "survey.pdf",
            ),
            shown_document_reply(reply),
        )

    def test_each_reason_a_file_is_not_kept_is_reported(self) -> None:
        held = {"page": False, "tooLarge": False, "loading": False, "name": ""}
        cases = {
            ShownDocumentState.WEB_PAGE: {"held": {**held, "page": True}},
            ShownDocumentState.LOADING: {"held": {**held, "loading": True}},
            ShownDocumentState.TOO_LARGE: {"held": {**held, "tooLarge": True}},
            ShownDocumentState.UNKEPT: {"held": {**held, "body": "not base64!"}},
        }
        for state, fields in cases.items():
            self.assertEqual(
                DriverShownDocument(URL, state),
                shown_document_reply({"url": URL, **fields}),
                state,
            )

    def test_a_document_the_tab_did_not_receive_is_judged_by_its_type(
        self,
    ) -> None:
        self.assertEqual(
            ShownDocumentState.WEB_PAGE,
            shown_document_reply({"url": URL, "type": "text/html"}).state,
        )
        self.assertEqual(
            ShownDocumentState.UNKEPT,
            shown_document_reply({"url": URL, "type": "application/pdf"}).state,
        )
        self.assertEqual(
            DriverShownDocument("", ShownDocumentState.UNKEPT),
            shown_document_reply(None),
        )


if __name__ == "__main__":
    unittest.main()
