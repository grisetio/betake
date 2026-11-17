from __future__ import annotations

import base64
import unittest
from typing import cast

from betake.driver import DriverMediaBody, DriverShownDocument, ShownDocumentState
from betake.firefox_data import data_watch_request, shown_document_reply
from betake.shown_documents import DOCUMENT_PAGE_TYPES, document_file, is_page_type

PDF = b"%PDF-1.4\nshown\n%%EOF\n"
URL = "https://journal.test/papers/tidewater.pdf"


def encoded(content: bytes) -> str:
    return base64.urlsafe_b64encode(content).decode()


class DocumentFileTests(unittest.TestCase):
    def test_the_name_comes_from_the_disposition_then_the_address(self) -> None:
        self.assertEqual(
            ("survey.pdf", "application/pdf"),
            document_file(URL, "survey.pdf", "application/pdf"),
        )
        self.assertEqual(
            ("tidewater.pdf", "application/pdf"),
            document_file(URL + "?x=1", "", "application/pdf; qs=0.9"),
        )

    def test_a_name_without_an_extension_gets_one_from_its_type(self) -> None:
        self.assertEqual(
            ("download.pdf", "application/pdf"),
            document_file("https://journal.test/download", "", "application/pdf"),
        )
        self.assertEqual(
            ("document.pdf", "application/pdf"),
            document_file("https://journal.test/", "", "application/pdf"),
        )

    def test_an_untyped_file_is_typed_from_its_name(self) -> None:
        self.assertEqual(
            ("tidewater.pdf", "application/pdf"),
            document_file(URL, "", "application/octet-stream"),
        )

    def test_only_markup_documents_are_web_pages(self) -> None:
        self.assertTrue(is_page_type("text/html; charset=utf-8"))
        self.assertTrue(is_page_type("application/xhtml+xml"))
        for shown in ("application/pdf", "text/plain", "image/png", None):
            self.assertFalse(is_page_type(shown), shown)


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
