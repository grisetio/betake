from __future__ import annotations

import io
import itertools
import json
import logging
import os
import queue
import socket
import stat
import tempfile
import threading
import time
import unittest
from collections.abc import Mapping
from contextlib import ExitStack
from dataclasses import replace
from pathlib import Path
from typing import TextIO, cast
from unittest import mock

from betake import cli, client
from betake.broker import Broker
from betake.cli import main
from betake.client import ClientResult
from betake.handoff import NO_DEVICE_REGISTERED, Handoff, ViewEntry
from betake.journal import SQLiteJournal
from betake.session import SESSION_ENVIRONMENT_VARIABLE
from betake.tailnet_node import TailnetSettings
from betake.view_passkeys import (
    LINK_SECONDS,
    AssertionRefused,
    LocalGate,
    PasskeyError,
    PasskeyStore,
    RegistrationState,
    SetupOperation,
    confirmation_proof,
    new_secret,
    registration_code,
    verifier_of,
)
from betake.view_setup import (
    HARNESS_SESSION,
    NOT_INTERACTIVE,
    SetupFailed,
    Terminal,
    register,
)
from betake.webauthn import Flag, WebAuthnError, b64url_decode
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    open_command_request,
    open_initial_tab,
    receive_message,
)
from tests.handoff_viewer_support import (
    RecordingNotifier,
    ScriptedViewer,
    authority_of,
    http_request,
    wait_until,
)
from tests.software_authenticator import Ceremony, SoftwareAuthenticator

ORIGIN = "http://localhost:8123"
REPOSITORY = Path(__file__).resolve().parents[1]


class Clock:
    def __init__(self) -> None:
        self.now = 1_000.0

    def __call__(self) -> float:
        return self.now


def private_directory(stack: ExitStack) -> Path:
    root = Path(stack.enter_context(tempfile.TemporaryDirectory())).resolve()
    return root / "view"


class GateTests(unittest.TestCase):
    def setUp(self) -> None:
        self._stack = ExitStack()
        self.addCleanup(self._stack.close)
        self.clock = Clock()
        self.revoked: list[str] = []
        self.store = PasskeyStore(private_directory(self._stack))
        self.gate = LocalGate(self.store, self.clock, self.revoked.append)
        self.authenticator = SoftwareAuthenticator()

    def submit(
        self, authenticator: SoftwareAuthenticator, ceremony: Ceremony | None = None
    ) -> tuple[str, str, bytes]:
        secret = new_secret()
        verifier = verifier_of(secret)
        self.gate.open_registration(verifier)
        options = self.gate.creation_options(secret)
        code = self.gate.submit_credential(
            secret,
            authenticator.create(options, ceremony or Ceremony(ORIGIN)),
            ORIGIN,
            "Chrome",
        )
        status = self.gate.registration_status(verifier)
        credential_id = b64url_decode(status["credential_id"])
        self.assertEqual(registration_code(secret, credential_id), code)
        return secret, verifier, credential_id

    def register(self, authenticator: SoftwareAuthenticator) -> bytes:
        secret, verifier, credential_id = self.submit(authenticator)
        state = self.gate.confirm_registration(
            verifier, confirmation_proof(secret, credential_id), ""
        )
        self.assertIs(RegistrationState.STORED, state)
        return credential_id

    def claim(
        self, authenticator: SoftwareAuthenticator, ceremony: Ceremony | None = None
    ) -> str:
        self.gate.open("handoff")
        options = self.gate.assertion_options("handoff")
        return self.gate.assert_view(
            "handoff", authenticator.get(options, ceremony or Ceremony(ORIGIN)), ORIGIN
        )

    def test_registration_stores_a_discoverable_credential_after_the_code(
        self,
    ) -> None:
        secret = new_secret()
        self.gate.open_registration(verifier_of(secret))
        public = cast(
            "dict[str, object]", self.gate.creation_options(secret)["publicKey"]
        )
        self.assertEqual({"id": "localhost", "name": "localhost"}, public["rp"])
        self.assertEqual(
            {
                "residentKey": "required",
                "requireResidentKey": True,
                "userVerification": "required",
            },
            public["authenticatorSelection"],
        )
        self.assertEqual("none", public["attestation"])
        self.assertEqual(
            [-7, -257],
            [
                parameter["alg"]
                for parameter in cast(
                    "list[dict[str, int]]", public["pubKeyCredParams"]
                )
            ],
        )
        credential_id = self.register(self.authenticator)
        (entry,) = self.store.load().credentials
        self.assertEqual(credential_id, entry.id)
        self.assertEqual("Bitwarden on Chrome", entry.label)
        self.assertTrue(self.claim(self.authenticator))

    def test_storage_is_owner_only(self) -> None:
        self.register(self.authenticator)
        self.assertEqual(0o600, stat.S_IMODE(self.store.path.stat().st_mode))
        self.assertEqual(0o700, stat.S_IMODE(self.store.path.parent.stat().st_mode))
        self.assertNotIn("private", self.store.path.read_text())

    def test_nothing_is_stored_without_the_confirmation_proof(self) -> None:
        for proof in (None, "0" * 64):
            with self.subTest(proof=proof):
                _, verifier, _ = self.submit(SoftwareAuthenticator())
                state = self.gate.confirm_registration(verifier, proof, "")
                self.assertIs(RegistrationState.REFUSED, state)
                self.assertEqual((), self.store.load().credentials)
                with self.assertRaises(PasskeyError):
                    self.gate.confirm_registration(verifier, proof, "")

    def test_a_link_works_once(self) -> None:
        secret, _, _ = self.submit(self.authenticator)
        self.assertFalse(self.gate.registration_usable(secret))
        with self.assertRaises(PasskeyError):
            self.gate.creation_options(secret)
        with self.assertRaises(PasskeyError):
            self.gate.submit_credential(
                secret,
                SoftwareAuthenticator().create(
                    {"publicKey": {"user": {"id": "AA"}, "challenge": "AA"}},
                    Ceremony(ORIGIN),
                ),
                ORIGIN,
                "",
            )

    def test_a_link_and_its_code_expire_after_ten_minutes(self) -> None:
        self.assertEqual(600.0, LINK_SECONDS)
        secret = new_secret()
        self.gate.open_registration(verifier_of(secret))
        self.clock.now += LINK_SECONDS - 1
        self.assertTrue(self.gate.registration_usable(secret))
        self.clock.now += 1
        self.assertFalse(self.gate.registration_usable(secret))
        self.assertFalse(self.gate.registering)
        stale, verifier, credential_id = self.submit(self.authenticator)
        self.clock.now += LINK_SECONDS
        self.assertEqual({"state": "expired"}, self.gate.registration_status(verifier))
        with self.assertRaises(PasskeyError):
            self.gate.confirm_registration(
                verifier, confirmation_proof(stale, credential_id), ""
            )
        self.assertEqual((), self.store.load().credentials)

    def test_registration_refuses_bad_ceremonies(self) -> None:
        cases = {
            "no user verification": Ceremony(ORIGIN, flags=Flag.USER_PRESENT),
            "no user presence": Ceremony(ORIGIN, flags=Flag.USER_VERIFIED),
            "wrong origin": Ceremony("http://evil.example:8123"),
            "another port": Ceremony("http://localhost:8124"),
            "wrong RP ID": Ceremony(ORIGIN, rp_id="evil.example"),
        }
        for name, ceremony in cases.items():
            with self.subTest(name), self.assertRaises(WebAuthnError):
                self.submit(SoftwareAuthenticator(), ceremony)
        self.assertEqual((), self.store.load().credentials)

    def test_assertion_refuses_bad_ceremonies(self) -> None:
        self.register(self.authenticator)
        cases = {
            "no user verification": Ceremony(ORIGIN, flags=Flag.USER_PRESENT),
            "no user presence": Ceremony(ORIGIN, flags=Flag.USER_VERIFIED),
            "wrong origin": Ceremony("http://evil.example:8123"),
            "another port": Ceremony("http://localhost:8124"),
            "wrong RP ID": Ceremony(ORIGIN, rp_id="evil.example"),
        }
        for name, ceremony in cases.items():
            with self.subTest(name), self.assertRaises(AssertionRefused):
                self.claim(self.authenticator, ceremony)
        self.claim(self.authenticator)
        with self.assertRaises(AssertionRefused):
            self.claim(self.authenticator, Ceremony(ORIGIN, count=0))

    def test_an_unregistered_passkey_is_refused(self) -> None:
        self.register(self.authenticator)
        stranger = replace(
            SoftwareAuthenticator(), user_handle=self.store.user_handle()
        )
        with self.assertRaises(AssertionRefused):
            self.claim(stranger)

    def test_a_challenge_answers_once_for_its_own_handoff(self) -> None:
        self.register(self.authenticator)
        self.gate.open("handoff")
        self.gate.open("other")
        options = self.gate.assertion_options("handoff")
        assertion = self.authenticator.get(options, Ceremony(ORIGIN))
        with self.assertRaises(AssertionRefused):
            self.gate.assert_view("other", assertion, ORIGIN)
        with self.assertRaises(AssertionRefused):
            self.gate.assert_view("handoff", assertion, ORIGIN)
        options = self.gate.assertion_options("handoff")
        assertion = self.authenticator.get(options, Ceremony(ORIGIN))
        self.gate.assert_view("handoff", assertion, ORIGIN)
        with self.assertRaises(AssertionRefused):
            self.gate.assert_view("handoff", assertion, ORIGIN)

    def test_a_challenge_expires(self) -> None:
        self.register(self.authenticator)
        self.gate.open("handoff")
        options = self.gate.assertion_options("handoff")
        self.clock.now += 120
        with self.assertRaises(AssertionRefused):
            self.gate.assert_view(
                "handoff", self.authenticator.get(options, Ceremony(ORIGIN)), ORIGIN
            )

    def test_zero_sign_counts_are_accepted_while_both_stay_zero(self) -> None:
        self.register(self.authenticator)
        for _ in range(2):
            self.claim(self.authenticator, Ceremony(ORIGIN, count=0))

    def test_a_removed_credential_is_refused_at_once(self) -> None:
        credential_id = self.register(self.authenticator)
        cookie = self.claim(self.authenticator)
        self.assertTrue(self.gate.holds("handoff", cookie))
        self.gate.remove(credential_id)
        self.assertEqual(["handoff"], self.revoked)
        self.assertFalse(self.gate.holds("handoff", cookie))
        with self.assertRaises(AssertionRefused):
            self.claim(self.authenticator)

    def test_a_credential_removed_by_another_process_is_refused_at_once(self) -> None:
        credential_id = self.register(self.authenticator)
        cookie = self.claim(self.authenticator)
        PasskeyStore(self.store.path.parent).remove(credential_id)
        self.assertFalse(self.gate.holds("handoff", cookie))
        self.assertEqual(["handoff"], self.revoked)

    def test_a_second_assertion_replaces_the_claim(self) -> None:
        self.register(self.authenticator)
        first = self.claim(self.authenticator)
        second = self.claim(self.authenticator)
        self.assertEqual(["handoff"], self.revoked)
        self.assertFalse(self.gate.holds("handoff", first))
        self.assertTrue(self.gate.holds("handoff", second))
        self.assertFalse(self.gate.release("handoff", first))
        self.assertTrue(self.gate.release("handoff", second))
        self.assertFalse(self.gate.holds("handoff", second))

    def test_closing_the_handoff_drops_its_claim_and_challenges(self) -> None:
        self.register(self.authenticator)
        cookie = self.claim(self.authenticator)
        options = self.gate.assertion_options("handoff")
        self.gate.close("handoff")
        self.assertFalse(self.gate.holds("handoff", cookie))
        self.gate.open("handoff")
        with self.assertRaises(AssertionRefused):
            self.gate.assert_view(
                "handoff", self.authenticator.get(options, Ceremony(ORIGIN)), ORIGIN
            )

    def test_a_record_for_another_rp_id_is_empty(self) -> None:
        self.register(self.authenticator)
        other = PasskeyStore(self.store.path.parent, "view.example.ts.net")
        self.assertEqual((), other.load().credentials)

    def test_a_readable_store_is_refused(self) -> None:
        self.register(self.authenticator)
        self.store.path.chmod(0o644)
        with self.assertRaises(PasskeyError):
            self.store.load()


class PageCopyTests(unittest.TestCase):
    def test_local_pages_match_the_helper_pages(self) -> None:
        go = REPOSITORY / "tailnet" / "internal" / "passkey" / "page"
        python = REPOSITORY / "src" / "betake"
        for helper, local in (
            ("assert.html", "passkey_assert.html"),
            ("register.html", "passkey_register.html"),
            ("passkey.js", "passkey.js"),
            ("passkey.css", "passkey.css"),
        ):
            with self.subTest(local):
                self.assertEqual(
                    (go / helper).read_bytes(), (python / local).read_bytes()
                )


class TTY(io.StringIO):
    def isatty(self) -> bool:
        return True


class SetupRefusalTests(unittest.TestCase):
    def run_setup(
        self, stdin: io.StringIO, stdout: io.StringIO, environ: dict[str, str]
    ) -> tuple[int, str, list[object]]:
        dispatched: list[object] = []
        err = io.StringIO()
        status = main(
            ["setup"],
            dispatch=lambda command: (
                dispatched.append(command)
                or ClientResult("setup", {"report": "Identity"})
            ),
            stdin=stdin,
            stdout=stdout,
            stderr=err,
            environ=environ,
            view_send=lambda operation, arguments: dispatched.append(operation) or {},
        )
        return status, err.getvalue(), dispatched

    def test_setup_refuses_without_terminals(self) -> None:
        for stdin, stdout in (
            (io.StringIO(), TTY()),
            (TTY(), io.StringIO()),
            (io.StringIO(), io.StringIO()),
        ):
            with self.subTest(stdin=stdin.isatty(), stdout=stdout.isatty()):
                status, err, dispatched = self.run_setup(stdin, stdout, {})
                self.assertEqual(2, status)
                self.assertIn(NOT_INTERACTIVE, err)
                self.assertEqual([], dispatched)

    def test_setup_refuses_inside_a_harness_session(self) -> None:
        for stdin, stdout in ((TTY(), TTY()), (io.StringIO(), io.StringIO())):
            with self.subTest(terminal=stdin.isatty()):
                status, err, dispatched = self.run_setup(
                    stdin, stdout, {"BETAKE_SESSION": "session-agent"}
                )
                self.assertEqual(2, status)
                self.assertIn(HARNESS_SESSION, err)
                self.assertEqual([], dispatched)

    def test_setup_at_a_terminal_goes_straight_to_the_view_steps(self) -> None:
        stdout = TTY()
        status, err, dispatched = self.run_setup(TTY("4\n"), stdout, {})
        self.assertEqual(0, status, err)
        self.assertFalse(
            any(
                getattr(sent, "operation", None) == "machine.setup"
                for sent in dispatched
            )
        )
        self.assertIn("Register this Mac's browser", stdout.getvalue())

    def test_the_machine_identity_report_needs_no_terminal(self) -> None:
        dispatched: list[object] = []
        out = io.StringIO()
        status = main(
            ["machine", "identity"],
            dispatch=lambda command: (
                dispatched.append(command)
                or ClientResult("machine identity", {"report": "Identity"})
            ),
            stdin=io.StringIO(),
            stdout=out,
            stderr=io.StringIO(),
            environ={"BETAKE_SESSION": "session-agent"},
        )
        self.assertEqual(0, status)
        self.assertEqual(
            ["machine.setup"], [getattr(sent, "operation", None) for sent in dispatched]
        )
        self.assertIn("Identity", out.getvalue())

    def test_tailnet_setup_runs_the_helper_on_the_terminal(self) -> None:
        with mock.patch.object(cli, "run_tailnet_setup", return_value=0) as helper:
            status, err, _ = self.run_setup(
                TTY(),
                TTY(),
                {
                    "BETAKE_TAILNET_HELPER": "/bin/betake-tailnet",
                    "BETAKE_DATA_DIR": "/state",
                },
            )
        self.assertEqual(0, status, err)
        settings = TailnetSettings(Path("/bin/betake-tailnet"), Path("/state/tailnet"))
        helper.assert_called_once_with(settings)
        self.assertEqual(
            ["/bin/betake-tailnet", "setup", "-state", "/state/tailnet"],
            settings.command("setup"),
        )


class Lines:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._text = ""

    def write(self, text: str) -> int:
        with self._lock:
            self._text += text
        return len(text)

    def flush(self) -> None:
        pass

    def value(self) -> str:
        with self._lock:
            return self._text


class Answers:
    def __init__(self) -> None:
        self.lines: queue.Queue[str] = queue.Queue()

    def __call__(self) -> str:
        return self.lines.get(timeout=10)


class Captured(logging.Handler):
    def __init__(self) -> None:
        super().__init__(logging.DEBUG)
        self.text: list[str] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.text.append(self.format(record))


class LocalViewTests(unittest.TestCase):
    request_ids = itertools.count()

    def setUp(self) -> None:
        self._stack = ExitStack()
        self.addCleanup(self._stack.close)
        self.root = Path(
            self._stack.enter_context(tempfile.TemporaryDirectory())
        ).resolve()
        self.store = PasskeyStore(self.root / "view")
        self.gate = LocalGate(self.store, time.monotonic)
        self.notifier = RecordingNotifier()
        self.driver = FakeDriver(url="https://accounts.example.com/login")
        self.driver.title = "Sign in"
        self.broker = Broker(
            self.root / "broker.sock",
            driver=self.driver,
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
            handoff_notifier=self.notifier,
            view_passkeys=self.gate,
        )
        self.logs = Captured()
        logging.getLogger().addHandler(self.logs)
        self.addCleanup(logging.getLogger().removeHandler, self.logs)
        self._stack.enter_context(RunningBroker(self.broker))
        open_initial_tab(self.broker.socket_path, session="agent")
        self.authenticator = SoftwareAuthenticator()

    def command(
        self,
        operation: str,
        arguments: dict[str, object] | None = None,
        *,
        session: str | None = None,
    ) -> dict[str, object]:
        with open_command_request(
            self.broker.socket_path,
            session=session,
            request_id=f"{operation}-{next(self.request_ids)}",
            operation=operation,
            arguments=arguments or {},
        ) as connection:
            receive_message(connection)
            return receive_message(connection)

    def post(
        self,
        url: str,
        body: object,
        *,
        origin: str | None = None,
        cookie: str | None = None,
    ) -> tuple[int, dict[str, object], dict[str, str]]:
        headers = {
            "Origin": origin or f"http://{authority_of(url)}",
            "Content-Type": "application/json",
        }
        if cookie is not None:
            headers["Cookie"] = cookie
        reply = http_request(
            url, method="POST", headers=headers, body=json.dumps(body).encode("utf-8")
        )
        return reply.status, json.loads(reply.body or b"{}"), reply.headers

    def browser_registers(self, link: str, authenticator: SoftwareAuthenticator) -> str:
        page = http_request(link)
        self.assertEqual(200, page.status)
        self.assertIn(b'data-page="register"', page.body)
        self.assertEqual(
            200, http_request(f"{link.rsplit('/', 1)[0]}/passkey.js").status
        )
        origin = f"http://{authority_of(link)}"
        status, options, _ = self.post(f"{link}/options", {})
        self.assertEqual(200, status, options)
        status, answer, _ = self.post(
            f"{link}/credential", authenticator.create(options, Ceremony(origin))
        )
        self.assertEqual(200, status, answer)
        return cast("str", answer["code"])

    def register_through_setup(self) -> tuple[str, str, Lines]:
        socket_path = str(self.broker.socket_path)
        out = Lines()
        answers = Answers()
        failures: list[Exception] = []

        def run() -> None:
            try:
                with mock.patch.dict(os.environ, {"BETAKE_SOCKET_PATH": socket_path}):
                    os.environ.pop(SESSION_ENVIRONMENT_VARIABLE, None)
                    register(Terminal(answers, cast("TextIO", out)), cli._view_send)
            except (SetupFailed, OSError, RuntimeError, queue.Empty) as error:
                failures.append(error)

        thread = threading.Thread(target=run)
        thread.start()
        wait_until(lambda: "/register/" in out.value())
        link = next(word for word in out.value().split() if "/register/" in word)
        code = self.browser_registers(link, self.authenticator)
        wait_until(lambda: f"code {code}?" in out.value())
        answers.lines.put("yes\n")
        answers.lines.put("\n")
        thread.join(10)
        self.assertEqual([], failures)
        self.assertIn("Stored", out.value())
        return link, code, out

    def begin_handoff(self) -> Handoff:
        connection = open_command_request(
            self.broker.socket_path,
            session="agent",
            request_id=f"handoff-{next(self.request_ids)}",
            operation="tab.handoff",
            arguments={"reason": "Sign in with your password"},
            timeout=15,
        )
        self.addCleanup(connection.close)
        self.assertEqual("accepted", receive_message(connection)["type"])
        self.notifier.wait_for_url(len(self.notifier.notices) + 1)
        return next(iter(self.broker._handoffs.values()))

    def view_link(self, handoff: Handoff) -> str:
        local_view = self.broker._local_view
        assert local_view is not None
        entry = local_view.entry(handoff)
        assert entry.link is not None, entry
        return entry.link

    def claim(self, link: str) -> str:
        origin = f"http://{authority_of(link)}"
        status, options, _ = self.post(f"{link}options", {"purpose": "view"})
        self.assertEqual(200, status, options)
        status, answer, headers = self.post(
            f"{link}assert", self.authenticator.get(options, Ceremony(origin))
        )
        self.assertEqual((200, {"claimed": True}), (status, answer))
        cookie = headers["set-cookie"]
        name = link.split("/")[-2]
        self.assertTrue(
            cookie.endswith(f"; Path=/h/{name}/; Secure; HttpOnly; SameSite=Strict")
        )
        return cookie.split(";", 1)[0]

    def test_setup_registers_this_browser_and_the_view_opens_after_an_assertion(
        self,
    ) -> None:
        self.register_through_setup()
        handoff = self.begin_handoff()
        link = self.view_link(handoff)
        self.assertRegex(link, r"^http://localhost:\d+/h/[A-Za-z0-9_-]{43}/$")
        before = http_request(link)
        self.assertEqual(200, before.status)
        self.assertEqual(
            (REPOSITORY / "src" / "betake" / "passkey_assert.html").read_bytes(),
            before.body,
        )
        for revealing in (b"accounts.example.com", b"Sign in with your password"):
            self.assertNotIn(revealing, before.body)
        self.assertEqual(404, http_request(f"{link}viewer.js").status)
        self.assertEqual(403, ScriptedViewer.connect(link))
        cookie = self.claim(link)
        after = http_request(link, headers={"Cookie": cookie})
        self.assertIn(b"viewer.js", after.body)
        self.assertIn(
            "connect-src 'self' ws://localhost:",
            after.headers["content-security-policy"],
        )
        self.assertEqual(
            403,
            ScriptedViewer.connect(
                link, origin="http://127.0.0.1:1", headers={"Cookie": cookie}
            ),
        )
        viewer = ScriptedViewer.connect(link, headers={"Cookie": cookie})
        assert isinstance(viewer, ScriptedViewer), viewer
        self.addCleanup(viewer.close)
        message = viewer.receive_message("handoff")
        self.assertIs(True, message["release"])
        status, answer, headers = self.post(f"{link}release", {}, cookie=cookie)
        self.assertEqual((200, {"released": True}), (status, answer))
        self.assertIn("Max-Age=0", headers["set-cookie"])
        self.assertEqual(403, ScriptedViewer.connect(link, headers={"Cookie": cookie}))

    def test_post_routes_check_origin_media_type_and_size(self) -> None:
        self.register_through_setup()
        link = self.view_link(self.begin_handoff())
        origin = f"http://{authority_of(link)}"
        for headers, status in (
            ({"Origin": "http://127.0.0.1:1", "Content-Type": "application/json"}, 403),
            ({"Origin": origin, "Content-Type": "text/plain"}, 415),
            ({"Content-Type": "application/json"}, 403),
        ):
            with self.subTest(headers=headers):
                reply = http_request(
                    f"{link}options", method="POST", headers=headers, body=b"{}"
                )
                self.assertEqual(status, reply.status)
        reply = http_request(
            f"{link}options",
            method="POST",
            headers={"Origin": origin, "Content-Type": "application/json"},
            body=b" " * 70_000,
        )
        self.assertEqual(413, reply.status)
        self.assertEqual(405, http_request(f"{link}options").status)

    def test_another_port_or_host_is_refused(self) -> None:
        self.register_through_setup()
        link = self.view_link(self.begin_handoff())
        port = int(authority_of(link).rsplit(":", 1)[1])
        for host in (f"localhost:{port + 1}", "localhost", "evil.example"):
            with self.subTest(host=host):
                self.assertEqual(421, http_request(link, host=host).status)

    def test_a_removed_credential_is_refused_and_its_viewer_closed(self) -> None:
        self.register_through_setup()
        link = self.view_link(self.begin_handoff())
        cookie = self.claim(link)
        viewer = ScriptedViewer.connect(link, headers={"Cookie": cookie})
        assert isinstance(viewer, ScriptedViewer), viewer
        self.addCleanup(viewer.close)
        viewer.receive_message("handoff")
        listed = result_passkeys(self.command(SetupOperation.LIST.value))
        removed = self.command(SetupOperation.REMOVE.value, {"id": listed[0]["id"]})
        self.assertEqual({"removed": True}, removed["result"], removed)

        def closed() -> bool:
            try:
                while viewer.receive() is not None:
                    pass
            except (ConnectionError, OSError):
                pass
            return True

        self.assertTrue(closed())
        self.assertEqual(403, ScriptedViewer.connect(link, headers={"Cookie": cookie}))
        self.assertIn(
            b'data-page="assert"', http_request(link, headers={"Cookie": cookie}).body
        )

    def test_the_entry_names_no_link_without_a_registered_device(self) -> None:
        handoff = self.begin_handoff()
        local_view = self.broker._local_view
        assert local_view is not None
        entry = local_view.entry(handoff)
        self.assertIsNone(entry.link)
        self.assertEqual(NO_DEVICE_REGISTERED, entry.unavailable)

    def test_the_token_page_on_the_loopback_address_still_works(self) -> None:
        self.begin_handoff()
        url = self.notifier.notices[-1].url
        self.assertRegex(url, r"^http://127\.0\.0\.1:\d+/h/")
        self.assertEqual(200, http_request(url).status)

    def test_links_and_codes_never_reach_broker_messages_the_journal_or_logs(
        self,
    ) -> None:
        frames: list[object] = []
        original_send = client._send_message
        original_receive = client._MessageReceiver.receive

        def sent(connection: socket.socket, message: Mapping[str, object]) -> None:
            frames.append(message)
            original_send(connection, message)

        def received(receiver: client._MessageReceiver) -> dict[str, object]:
            message = original_receive(receiver)
            frames.append(message)
            return message

        with (
            mock.patch.object(client, "_send_message", sent),
            mock.patch.object(client._MessageReceiver, "receive", received),
        ):
            link, code, out = self.register_through_setup()
        secret = link.rsplit("/", 1)[1]
        self.assertIn(link, out.value())
        self.assertIn(code, out.value())
        self.assertTrue(
            any(
                isinstance(frame, dict)
                and frame.get("operation") == SetupOperation.CONFIRM.value
                for frame in frames
            )
        )
        wire = json.dumps(frames)
        journal = b"".join(
            path.read_bytes()
            for path in (self.root / "journal").rglob("*")
            if path.is_file()
        )
        logs = "\n".join(self.logs.text)
        for value in (secret, code, "/register/"):
            with self.subTest(value=value):
                self.assertNotIn(value, wire)
                self.assertNotIn(value.encode("ascii"), journal)
                self.assertNotIn(value, logs)
        self.assertEqual(1, len(self.store.load().credentials))

    def test_view_setup_refuses_a_harness_session(self) -> None:
        for operation in SetupOperation:
            with self.subTest(operation=operation.value):
                answer = self.command(operation.value, {}, session="agent")
                error = cast("dict[str, object]", answer["error"])
                self.assertEqual("unsupported_operation", error["code"], answer)

    def test_a_used_link_is_refused(self) -> None:
        link, _, _ = self.register_through_setup()
        self.assertEqual(404, http_request(link).status)
        status, _, _ = self.post(f"{link}/options", {})
        self.assertEqual(404, status)


class ElsewhereView:
    def viewing(self, handoff: Handoff) -> bool:
        return False

    def start(self) -> None:
        pass

    async def admit(self, handoff: Handoff) -> str:
        raise AssertionError(handoff)

    def entry(self, handoff: Handoff) -> ViewEntry:
        raise AssertionError(handoff)

    def status(self) -> dict[str, object]:
        return {"mode": "elsewhere"}

    async def revoke(self, handoff: Handoff) -> None:
        pass

    async def close(self) -> None:
        pass


class ElsewhereViewSetupTests(unittest.TestCase):
    def test_local_registration_is_refused_while_another_view_serves(self) -> None:
        with ExitStack() as stack:
            root = Path(stack.enter_context(tempfile.TemporaryDirectory())).resolve()
            gate = LocalGate(PasskeyStore(root / "view"), time.monotonic)
            broker = Broker(
                root / "broker.sock",
                driver=FakeDriver(),
                journal_factory=lambda: SQLiteJournal.open(root / "journal"),
                handoff_notifier=RecordingNotifier(),
                handoff_view=ElsewhereView(),
                view_passkeys=gate,
            )
            stack.enter_context(RunningBroker(broker))
            with open_command_request(
                broker.socket_path,
                session=None,
                request_id="open",
                operation=SetupOperation.OPEN.value,
                arguments={"verifier": "verifier"},
            ) as connection:
                receive_message(connection)
                answer = receive_message(connection)
        error = cast("dict[str, object]", answer["error"])
        self.assertEqual("unsupported_operation", error["code"], answer)
        self.assertEqual({"state": "expired"}, gate.registration_status("verifier"))


def result_passkeys(answer: dict[str, object]) -> list[dict[str, str]]:
    result = cast("dict[str, object]", answer["result"])
    return cast("list[dict[str, str]]", result["passkeys"])
