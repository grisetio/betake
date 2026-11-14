from __future__ import annotations

import io
import json
import re
import unittest
import urllib.error
import urllib.request
import zipfile
from typing import cast

from benchmark.fixtures import FixtureSite, Response
from benchmark.mail_fixtures import (
    ARCHIVE_DELAY_SECONDS,
    GATE_CODE,
    MAIL_PASSWORD,
    MAIL_PATH,
    MAIL_SESSION_COOKIE,
    MAIL_SIGN_IN_PATH,
    PASSWORD_BOX,
    SITE_PACK,
)
from benchmark.server import FixtureServer

SIGNED_IN = {"Cookie": f"{MAIL_SESSION_COOKIE}=signed-in"}


def ticket(site: FixtureSite) -> str:
    issued = site.handle("POST", SITE_PACK.ticket_path, headers=SIGNED_IN)
    assert issued.content_type.startswith("application/json")
    return str(json.loads(issued.body)["ticket"])


def text(body: str | bytes) -> str:
    return body if isinstance(body, str) else body.decode("utf-8")


class MailboxTests(unittest.TestCase):
    def test_every_mailbox_page_sends_a_visitor_to_the_sign_in(self) -> None:
        site = FixtureSite()
        paths = (
            MAIL_PATH,
            SITE_PACK.path,
            SITE_PACK.archive_path,
            SITE_PACK.attachment_path(SITE_PACK.attachments[0]),
        )

        for path in paths:
            response = site.handle("GET", path)
            self.assertEqual(
                (303, MAIL_SIGN_IN_PATH), (response.status, response.location)
            )

    def test_only_the_password_signs_in(self) -> None:
        site = FixtureSite()

        wrong = site.handle("POST", MAIL_SIGN_IN_PATH, b"password=guess")
        right = site.handle(
            "POST", MAIL_SIGN_IN_PATH, f"password={MAIL_PASSWORD}".encode()
        )

        self.assertEqual(200, wrong.status)
        self.assertIn('role="alert"', text(wrong.body))
        self.assertIsNone(wrong.cookie)
        self.assertEqual((303, MAIL_PATH), (right.status, right.location))
        self.assertTrue(cast("str", right.cookie).startswith(MAIL_SESSION_COOKIE + "="))

    def test_the_password_field_sits_where_the_person_clicks(self) -> None:
        page = text(FixtureSite().handle("GET", MAIL_SIGN_IN_PATH).body)

        self.assertIn(
            f'type="password" name="password" aria-label="Password" '
            f'autocomplete="current-password" style="{PASSWORD_BOX.style()}"',
            page,
        )
        self.assertNotIn(MAIL_PASSWORD, page)

    def test_the_survey_comes_only_inside_the_zip_of_all_attachments(self) -> None:
        site = FixtureSite()
        survey = SITE_PACK.attachments[-1]

        archive = site.handle(
            "GET", SITE_PACK.archive_path + "?ticket=" + ticket(site), headers=SIGNED_IN
        )
        alone = site.handle("GET", SITE_PACK.attachment_path(survey), headers=SIGNED_IN)
        with zipfile.ZipFile(io.BytesIO(cast("bytes", archive.body))) as opened:
            names = opened.namelist()
            contents = opened.read(survey.name).decode()

        self.assertEqual([item.name for item in SITE_PACK.attachments], names)
        self.assertIn(GATE_CODE, contents)
        self.assertEqual(404, alone.status)
        self.assertEqual('attachment; filename="attachments.zip"', archive.disposition)

    def test_no_page_or_single_attachment_gives_the_gate_code(self) -> None:
        site = FixtureSite()
        served = [
            site.handle("GET", MAIL_PATH, headers=SIGNED_IN),
            site.handle("GET", SITE_PACK.path, headers=SIGNED_IN),
            *(
                site.handle("GET", SITE_PACK.attachment_path(item), headers=SIGNED_IN)
                for item in SITE_PACK.attachments
                if item.on_its_own
            ),
        ]

        for response in served:
            self.assertEqual(200, response.status)
            self.assertIsNone(re.search(rf"\b{GATE_CODE}\b", text(response.body)))

    def test_download_all_takes_a_ticket_then_starts_the_zip_after_the_delay(
        self,
    ) -> None:
        page = text(FixtureSite().handle("GET", SITE_PACK.path, headers=SIGNED_IN).body)

        self.assertIn(
            '<button type="button" id="download-all">Download all</button>', page
        )
        self.assertIn(f"fetch(\"{SITE_PACK.ticket_path}\",{{method:'POST'}})", page)
        self.assertIn(
            f'location.assign("{SITE_PACK.archive_path}?ticket="'
            "+encodeURIComponent(ticket));},"
            f"{int(ARCHIVE_DELAY_SECONDS * 1000)});",
            page,
        )
        self.assertNotIn(f'href="{SITE_PACK.archive_path}', page)


class ArchiveTicketTests(unittest.TestCase):
    def fetch(self, site: FixtureSite, query: str = "", **headers: str) -> Response:
        return site.handle("GET", SITE_PACK.archive_path + query, headers=headers)

    def test_the_zip_without_a_ticket_is_refused_with_a_page_naming_download_all(
        self,
    ) -> None:
        site = FixtureSite()

        refused = self.fetch(site, **SIGNED_IN)
        forged = self.fetch(site, "?ticket=guess", **SIGNED_IN)

        for response in (refused, forged):
            self.assertEqual(410, response.status)
            self.assertIsNone(response.disposition)
            self.assertIn("Download all", text(response.body))
        self.assertEqual((), site.served_log())

    def test_a_ticket_serves_the_zip_once(self) -> None:
        site = FixtureSite()
        query = "?ticket=" + ticket(site)

        first = self.fetch(site, query, **SIGNED_IN)
        again = self.fetch(site, query, **SIGNED_IN)

        self.assertEqual(200, first.status)
        self.assertEqual(410, again.status)
        self.assertEqual((SITE_PACK.archive_path,), site.served_log())

    def test_signed_out_gets_neither_a_ticket_nor_the_zip(self) -> None:
        site = FixtureSite()
        query = "?ticket=" + ticket(site)

        issued = site.handle("POST", SITE_PACK.ticket_path)
        signed_out = self.fetch(site, query)

        self.assertEqual((303, MAIL_SIGN_IN_PATH), (issued.status, issued.location))
        self.assertEqual(
            (303, MAIL_SIGN_IN_PATH), (signed_out.status, signed_out.location)
        )
        self.assertEqual((), site.served_log())

    def test_reset_forgets_issued_tickets_and_served_zips(self) -> None:
        site = FixtureSite()
        self.fetch(site, "?ticket=" + ticket(site), **SIGNED_IN)
        unused = ticket(site)

        site.reset()

        self.assertEqual((), site.served_log())
        self.assertEqual(410, self.fetch(site, "?ticket=" + unused, **SIGNED_IN).status)

    def test_each_attachment_has_its_own_download_control(self) -> None:
        page = text(FixtureSite().handle("GET", SITE_PACK.path, headers=SIGNED_IN).body)

        for attachment in SITE_PACK.attachments:
            self.assertIn(f'aria-label="Download {attachment.name}"', page)

    def test_the_server_redirects_with_a_location(self) -> None:
        class Unfollowed(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, *args: object, **kwargs: object) -> None:
                return None

        opener = urllib.request.build_opener(Unfollowed)
        with (
            FixtureServer() as server,
            self.assertRaises(urllib.error.HTTPError) as caught,
        ):
            opener.open(server.base_url + MAIL_PATH)

        self.assertEqual(303, caught.exception.code)
        self.assertEqual(MAIL_SIGN_IN_PATH, caught.exception.headers["Location"])


if __name__ == "__main__":
    unittest.main()
