from __future__ import annotations

import stat
import tempfile
import unittest
from contextlib import ExitStack
from dataclasses import replace
from pathlib import Path
from typing import cast

from live_web.view_passkeys import (
    LINK_SECONDS,
    AssertionRefused,
    LocalGate,
    PasskeyError,
    PasskeyStore,
    RegistrationState,
    confirmation_proof,
    new_secret,
    registration_code,
    verifier_of,
)
from live_web.webauthn import Flag, WebAuthnError, b64url_decode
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
        python = REPOSITORY / "src" / "live_web"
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
