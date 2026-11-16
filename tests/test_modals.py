from __future__ import annotations

import asyncio
import unittest
from collections.abc import Sequence
from typing import TypedDict, Unpack, cast

from betake.driver import (
    DriverInertness,
    DriverModalCover,
    DriverPoint,
    ObservationLookupKind,
    VisibleInputMarker,
)
from betake.modals import ModalGuard, describe_dismissed, describe_modal
from betake.observation import (
    DescribedElement,
    ObservationDocument,
    ObservationEngine,
    ObservationFrame,
    ObservationMatch,
    ObservationNode,
    ObservationPage,
)
from betake.reference import dismissed_notice, modal_notice
from betake.registry import CONSENT_HANDLER_QUIET_MS, CONSENT_HANDLER_WAIT_MS
from tests.broker_test_support import FakeDriver

WORKSPACE = "workspace"
TAB = "tab-1"


class Target:
    def __init__(self, label: str) -> None:
        self.label = label

    def __repr__(self) -> str:
        return f"Target({self.label})"


def node(
    role: str, name: str | None = None, *children: ObservationNode | ObservationFrame
) -> ObservationNode:
    return ObservationNode(
        role,
        name,
        target=Target(f"{role}:{name}"),
        interactive=role in {"button", "link", "textbox"},
        children=children,
    )


class FakeClock:
    def __init__(self) -> None:
        self.now = 0.0

    def time(self) -> float:
        return self.now

    async def sleep_until(self, deadline: float) -> None:
        self.now = max(self.now, deadline)


class ModalOptions(TypedDict, total=False):
    role: str
    name: str | None
    escapable: bool
    inert: int
    residue_polls: int
    closes: bool


class ModalPage(FakeDriver):
    def __init__(
        self,
        *contents: ObservationNode | ObservationFrame,
        role: str = "dialog",
        name: str | None = None,
        escapable: bool = False,
        inert: int = 4,
        residue_polls: int = 0,
        closes: bool = True,
    ) -> None:
        super().__init__()
        self.behind = node("button", "Add Widget")
        self.dialog = node(role, name, *contents)
        self.escapable = escapable
        self.inert = inert
        self.residue_polls = residue_polls
        self.closes = closes
        self.open = True
        self.actions: list[tuple[str, object]] = []
        self.inertness_calls = 0

    def close(self) -> None:
        if self.closes:
            self.open = False

    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> ObservationPage:
        if target is self.dialog.target:
            return ObservationPage(
                "https://example.test/", ObservationDocument((self.dialog,))
            )
        parts = (self.behind, self.dialog) if self.open else (self.behind,)
        return ObservationPage("https://example.test/", ObservationDocument(parts))

    async def find(
        self,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
    ) -> tuple[ObservationMatch, ...]:
        return ()

    async def inertness(
        self, tab_id: str, *, dialogs: Sequence[object] = ()
    ) -> DriverInertness:
        self.inertness_calls += 1
        cover = DriverModalCover(self.inert, self.escapable) if self.open else None
        if not self.open and self.residue_polls > 0:
            self.residue_polls -= 1
            residue = self.inert
        else:
            residue = self.inert if self.open else 0
        if not dialogs:
            return DriverInertness(() if cover is None else (cover,), residue)
        return DriverInertness(
            tuple(cover if item is self.dialog.target else None for item in dialogs),
            residue,
        )

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None:
        mark_visible_input()
        self.actions.append(("click", target))
        self.close()

    async def press(
        self,
        tab_id: str,
        key: str,
        *,
        target: object | None,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.actions.append(("press", key))
        if key == "Escape" and self.escapable:
            self.close()

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        return tuple(
            next((index for index, item in enumerate(known) if item is target), None)
            for target in found
        )


PURPOSES: tuple[str, ...] = (
    "mesure d'audience",
    "personnalisation des contenus",
    "publicité",
)
NOTICE_REJECT = "Refuser: Refuser notre traitement des données et fermer"
NOTICE_ACCEPT = "Accepter: Accepter notre traitement des données et fermer"
SAVE = "Enregistrer vos préférences et fermer"
BACK = "fermer et revenir à la vue de gestion de consentement"


class ConsentPage(FakeDriver):
    def __init__(
        self,
        *,
        preferences: bool = True,
        chosen: dict[str, str] | None = None,
        sticky: frozenset[str] = frozenset(),
        purposes: tuple[str, ...] = PURPOSES,
        extra: tuple[tuple[str, str, tuple[str, ...]], ...] = (),
        save: str = SAVE,
    ) -> None:
        super().__init__()
        self.purposes = purposes
        self.extra = extra
        self.save = save
        self.preferences_open = preferences
        self.notice_open = True
        self.choices = dict(chosen or {})
        self.sticky = sticky
        self.saved: str | None = None
        self.actions: list[str] = []
        self.targets: dict[str, Target] = {}
        self.preferences = self.target("preferences")
        self.notice = self.target("notice")
        self.clock: FakeClock | None = None
        self.busy_until = 0.0
        self.handled_at: float | None = None
        self.pressed_at: list[float] = []

    def now(self) -> float:
        return 0.0 if self.clock is None else self.clock.now

    async def consent_handler_busy(self, tab_id: str) -> bool:
        return self.now() < self.busy_until

    def target(self, label: str) -> Target:
        return self.targets.setdefault(label, Target(label))

    def control(
        self, role: str, name: str, states: tuple[str, ...] = ()
    ) -> ObservationNode:
        return ObservationNode(
            role, name, states, target=self.target(name), interactive=True
        )

    def preferences_dialog(self) -> ObservationNode:
        options: list[ObservationNode] = []
        for purpose in self.purposes:
            for choice, word in (("refuse", "Refuser"), ("accept", "Accepter")):
                checked = ("checked",) if self.choices.get(purpose) == choice else ()
                options.append(self.control("radio", f"{word} {purpose}", checked))
        options.extend(
            self.control(role, name, states) for role, name, states in self.extra
        )
        complete = self.complete()
        return ObservationNode(
            "dialog",
            None,
            target=self.preferences,
            children=(
                ObservationNode("heading", "Vos données, vos choix"),
                self.control("button", BACK),
                *options,
                self.control("button", self.save, () if complete else ("disabled",)),
            ),
        )

    def notice_dialog(self) -> ObservationNode:
        return ObservationNode(
            "dialog",
            "Gestion du consentement",
            target=self.notice,
            children=(
                ObservationNode("heading", "Nous respectons votre vie privée"),
                self.control("button", "En savoir plus"),
                self.control("button", NOTICE_REJECT),
                self.control("button", NOTICE_ACCEPT),
            ),
        )

    def dialogs(self) -> list[ObservationNode]:
        if self.handled_at is not None and self.now() >= self.handled_at:
            self.preferences_open = self.notice_open = False
        shown = []
        if self.preferences_open:
            shown.append(self.preferences_dialog())
        if self.notice_open:
            shown.append(self.notice_dialog())
        return shown

    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> ObservationPage:
        dialogs = self.dialogs()
        parts = [dialog for dialog in dialogs if dialog.target is target] or [
            self.control("button", "Prendre rendez-vous"),
            *dialogs,
        ]
        return ObservationPage(
            "https://example.test/", ObservationDocument(tuple(parts))
        )

    async def find(
        self,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
    ) -> tuple[ObservationMatch, ...]:
        return ()

    async def inertness(
        self, tab_id: str, *, dialogs: Sequence[object] = ()
    ) -> DriverInertness:
        open_targets = [dialog.target for dialog in self.dialogs()]
        cover = DriverModalCover(40, escapable=False)
        if not dialogs:
            return DriverInertness(
                (cover,) if open_targets else (), 40 if open_targets else 0
            )
        return DriverInertness(
            tuple(cover if item in open_targets else None for item in dialogs),
            40 if open_targets else 0,
        )

    async def behind_dialog(
        self, tab_id: str, dialog: object, targets: Sequence[object]
    ) -> tuple[bool, ...]:
        inside_notice = {
            cast("ObservationNode", child).target
            for child in self.notice_dialog().children
        }
        return tuple(
            dialog is self.preferences
            and self.preferences_open
            and target in inside_notice
            for target in targets
        )

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None:
        mark_visible_input()
        name = next(name for name, known in self.targets.items() if known is target)
        self.actions.append(name)
        self.pressed_at.append(self.now())
        if name in (NOTICE_REJECT, NOTICE_ACCEPT):
            self.close("refused" if name == NOTICE_REJECT else "accepted")
        elif name == self.save and self.complete():
            accepted = "accept" in self.choices.values() or any(
                set(states) & {"checked", "pressed"}
                and not role_name.startswith("Refuser")
                for _, role_name, states in self.extra
            )
            self.close("accepted" if accepted else "refused")
        elif name.startswith(("Refuser ", "Accepter ")):
            word, purpose = name.split(" ", 1)
            if purpose not in self.sticky:
                self.choices[purpose] = "refuse" if word == "Refuser" else "accept"

    def complete(self) -> bool:
        return all(purpose in self.choices for purpose in self.purposes)

    def close(self, saved: str) -> None:
        self.saved = saved
        self.preferences_open = False
        self.notice_open = False

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        return tuple(
            next((index for index, item in enumerate(known) if item is target), None)
            for target in found
        )


def guard(
    page: ModalPage | ConsentPage,
) -> tuple[ModalGuard, ObservationEngine, FakeClock]:
    clock = FakeClock()
    engine = ObservationEngine(page)
    return ModalGuard(page, engine, clock, release_ms=2000, poll_ms=100), engine, clock


def promotion(**options: Unpack[ModalOptions]) -> ModalPage:
    return ModalPage(
        node("heading", "Fastfolio has a Discord"),
        node("link", "Join Discord"),
        node("button", "×"),
        **options,
    )


def waitlist() -> ModalPage:
    return ModalPage(
        node("heading", "Join the waitlist"),
        node("textbox", "Email"),
        node("button", "Join"),
        node("button", "Close"),
    )


class ModalGuardTests(unittest.TestCase):
    def test_a_promotion_is_dismissed_with_its_close_control(self) -> None:
        page = promotion(residue_polls=3)
        modals, _, clock = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertIsNone(check.open)
        self.assertEqual(
            [{"role": "dialog", "name": "Fastfolio has a Discord"}],
            [describe_dismissed(modal) for modal in check.dismissed],
        )
        self.assertEqual([("click", page.dialog.children[2].target)], page.actions)
        self.assertEqual(0, page.residue_polls)
        self.assertAlmostEqual(0.3, clock.now)

    def test_a_modal_holding_form_fields_is_reported_and_left_open(self) -> None:
        page = waitlist()
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        assert check.open is not None
        self.assertEqual((), check.dismissed)
        self.assertEqual([], page.actions)
        self.assertTrue(page.open)
        self.assertEqual("Join the waitlist", check.open.name)
        self.assertTrue(check.open.holds_fields)
        self.assertIs(
            page.dialog.children[3].target,
            cast("DescribedElement", check.open.close).target,
        )

    def test_a_modal_without_an_unambiguous_dismissal_is_left_open(self) -> None:
        page = ModalPage(node("heading", "Saving"), node("button", "Continue"))
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        assert check.open is not None
        self.assertIsNone(check.open.close)
        self.assertEqual([], page.actions)

    def test_a_control_that_closes_something_other_than_the_modal_is_not_its_close(
        self,
    ) -> None:
        page = ModalPage(
            node("heading", "Account settings"),
            node("button", "Close account"),
            node("button", "Dismiss all alerts"),
        )
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        assert check.open is not None
        self.assertIsNone(check.open.close)
        self.assertEqual([], page.actions)

    def test_close_controls_are_recognized_in_the_languages_betake_meets(
        self,
    ) -> None:
        for name in (
            "Fermer",
            "fermer la fenêtre",
            "Fermer la boîte de dialogue",
            "Non merci",
            "Non, merci",
            "Plus tard",
            "Pas maintenant",
            "Schließen",
            "Fenster schließen",
            "Nein danke",
            "Vielleicht später",
            "Jetzt nicht",
            "Cerrar",
            "Cerrar ventana",
            "No, gracias",
            "Ahora no",
            "Más tarde",
            "Chiudi",
            "Chiudi la finestra",
            "No grazie",
            "Non ora",
            "Più tardi",
        ):
            with self.subTest(name=name):
                page = ModalPage(
                    node("heading", "Télécharger l'application"),
                    node("button", name),
                )
                modals, _, _ = guard(page)

                check = asyncio.run(modals.before(WORKSPACE, TAB))

                self.assertIsNone(check.open)
                self.assertEqual(
                    [("click", page.dialog.children[1].target)], page.actions
                )

    def test_a_control_that_acts_before_closing_is_not_a_close_control(
        self,
    ) -> None:
        for name in (
            "Enregistrer et fermer",
            "Accepter et fermer",
            "Accepter & Fermer",
            "Fermer le compte",
            "Speichern und schließen",
            "Akzeptieren und schließen",
            "Guardar y cerrar",
            "Aceptar y cerrar",
            "Cerrar sesión",
            "Salva e chiudi",
            "Accetta e chiudi",
        ):
            with self.subTest(name=name):
                page = ModalPage(
                    node("heading", "Télécharger l'application"),
                    node("button", name),
                )
                modals, _, _ = guard(page)

                check = asyncio.run(modals.before(WORKSPACE, TAB))

                assert check.open is not None
                self.assertIsNone(check.open.close)
                self.assertEqual([], page.actions)

    def test_a_consent_dialog_offers_a_close_named_in_french(self) -> None:
        page = ModalPage(
            node("heading", "Vos préférences de consentement"),
            node("button", "Accepter"),
            node("button", "fermer et revenir à la vue de gestion de consentement"),
        )
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        assert check.open is not None
        self.assertTrue(check.open.consent)
        self.assertIs(
            page.dialog.children[2].target,
            cast("DescribedElement", check.open.close).target,
        )
        self.assertEqual([], page.actions)

    def test_a_consent_notice_is_refused_with_its_reject_control(self) -> None:
        page = ConsentPage(preferences=False)
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertIsNone(check.open)
        self.assertEqual("refused", page.saved)
        self.assertEqual([NOTICE_REJECT], page.actions)
        self.assertEqual(
            [
                {
                    "role": "dialog",
                    "name": "Gestion du consentement",
                    "consent": "refused",
                }
            ],
            [describe_dismissed(modal) for modal in check.dismissed],
        )

    def clocked(self, page: ConsentPage) -> tuple[ModalGuard, FakeClock]:
        modals, _, clock = guard(page)
        page.clock = clock
        return modals, clock

    def test_consent_is_refused_only_after_the_handler_has_stayed_quiet(
        self,
    ) -> None:
        for busy_until in (0.0, 4.0):
            with self.subTest(busy_until=busy_until):
                page = ConsentPage(preferences=False)
                page.busy_until = busy_until
                modals, _ = self.clocked(page)

                check = asyncio.run(modals.before(WORKSPACE, TAB))

                self.assertIsNone(check.open)
                self.assertEqual([NOTICE_REJECT], page.actions)
                self.assertGreaterEqual(
                    page.pressed_at[0], busy_until + CONSENT_HANDLER_QUIET_MS / 1000
                )

    def test_a_consent_dialog_the_handler_closes_is_left_to_it(self) -> None:
        page = ConsentPage(preferences=False)
        page.busy_until = page.handled_at = 3.0
        modals, _ = self.clocked(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertIsNone(check.open)
        self.assertEqual((), check.dismissed)
        self.assertEqual([], page.actions)

    def test_a_handler_still_working_is_never_raced_and_is_retried_later(
        self,
    ) -> None:
        page = ConsentPage(preferences=False)
        page.busy_until = 1_000.0
        modals, clock = self.clocked(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        assert check.open is not None
        self.assertEqual([], page.actions)
        self.assertLessEqual(clock.now, CONSENT_HANDLER_WAIT_MS / 1000)
        page.busy_until = clock.now
        again = asyncio.run(modals.before(WORKSPACE, TAB))
        self.assertIsNone(again.open)
        self.assertEqual([NOTICE_REJECT], page.actions)

    def test_reject_controls_are_recognized_and_accepting_ones_never(self) -> None:
        for name, pressed in (
            ("Refuser: Refuser notre traitement des données et fermer", True),
            ("Tout refuser", True),
            ("Refuser et fermer", True),
            ("Continuer sans accepter", True),
            ("Reject all", True),
            ("Decline optional cookies", True),
            ("Only necessary cookies", True),
            ("Alle ablehnen", True),
            ("Nur notwendige Cookies", True),
            ("Rechazar todo", True),
            ("Rifiuta tutti", True),
            ("Disagree: Disagree to our data processing and close", True),
            ("Refuser et accepter les cookies essentiels", False),
            ("Reject: accept all but advertising", False),
            ("Reject: Delete my account", False),
            ("Refuser: Supprimer mon compte", False),
            ("Decline invitation", False),
            ("Accept all", False),
            ("Refuser Cookies de mesure d'audience", False),
            ("Tout accepter", False),
        ):
            with self.subTest(name=name):
                page = ModalPage(
                    node("heading", "Cookies"),
                    node("button", name),
                    node("button", "Cookie settings"),
                )
                modals, _, _ = guard(page)

                check = asyncio.run(modals.before(WORKSPACE, TAB))

                self.assertEqual(
                    [("click", page.dialog.children[1].target)] if pressed else [],
                    page.actions,
                )
                self.assertEqual(pressed, check.open is None)

    def test_a_dialog_not_about_consent_is_never_refused(self) -> None:
        for heading, controls in (
            (
                "Terms updated",
                (
                    node("link", "Privacy policy"),
                    node("button", "Decline"),
                    node("button", "Accept"),
                ),
            ),
            (
                "Privacy policy updated",
                (
                    node("link", "Privacy policy"),
                    node("link", "Cookie policy"),
                    node("button", "Decline"),
                    node("button", "Accept"),
                ),
            ),
            (
                "Allow Acme to access your account?",
                (
                    node("link", "Privacy policy"),
                    node("button", "Deny"),
                    node("button", "Allow"),
                ),
            ),
            (
                "Join the team",
                (
                    node("button", "Reject"),
                    node("button", "Decline invitation"),
                    node("link", "Privacy"),
                ),
            ),
        ):
            with self.subTest(heading=heading):
                page = ModalPage(node("heading", heading), *controls)
                modals, _, _ = guard(page)

                check = asyncio.run(modals.before(WORKSPACE, TAB))

                assert check.open is not None
                self.assertFalse(check.open.refusable)
                self.assertEqual([], page.actions)

    def test_a_consent_dialog_holding_a_typed_field_is_left_open(self) -> None:
        page = ModalPage(
            node("heading", "Cookies and newsletter"),
            node("textbox", "Email"),
            node("button", "Reject all"),
            node("button", "Accept all"),
        )
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        assert check.open is not None
        self.assertFalse(check.open.refusable)
        self.assertEqual([], page.actions)

    def test_a_covered_reject_without_refuse_options_presses_nothing(self) -> None:
        page = ConsentPage(purposes=(), extra=(("button", "Gérer les cookies", ()),))
        modals, engine, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        assert check.open is not None
        self.assertEqual([], page.actions)
        self.assertIsNone(page.saved)
        reject_ref = asyncio.run(modals.close_ref(WORKSPACE, TAB, check.open))
        assert reject_ref is not None
        self.assertIs(
            page.target(NOTICE_REJECT), engine.active_refs(WORKSPACE, TAB)[reject_ref]
        )

    def test_a_consent_dialog_whose_choices_all_read_refused_is_saved(self) -> None:
        page = ConsentPage(chosen=dict.fromkeys(PURPOSES, "refuse"))
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertIsNone(check.open)
        self.assertEqual([SAVE], page.actions)
        self.assertEqual("refused", page.saved)

    def test_consent_is_never_saved_while_any_choice_stays_on(self) -> None:
        for role, name, states in (
            ("checkbox", "Partage avec nos partenaires", ("checked",)),
            ("checkbox", "Partenaires", ("checked=mixed",)),
            ("switch", "Mesure d'audience", ("checked",)),
            ("menuitemcheckbox", "Vidéos intégrées", ("checked",)),
            ("radio", "I accept", ("checked",)),
            ("radio", "Yes", ("checked",)),
            ("radio", "On", ("checked",)),
            ("radio", "Zulassen", ("checked",)),
            ("radio", "Einverstanden", ("checked",)),
            ("radio", "Alle erlauben", ("checked",)),
            ("radio", "Consenti", ("checked",)),
            ("radio", "De acuerdo", ("checked",)),
            ("button", "Publicité ciblée", ("pressed",)),
        ):
            for chosen in (dict.fromkeys(PURPOSES, "refuse"), {"publicité": "refuse"}):
                with self.subTest(name=name, chosen=len(chosen)):
                    page = ConsentPage(chosen=chosen, extra=((role, name, states),))
                    modals, _, _ = guard(page)

                    check = asyncio.run(modals.before(WORKSPACE, TAB))

                    assert check.open is not None
                    self.assertIsNone(page.saved)
                    self.assertNotIn(SAVE, page.actions)
                    self.assertNotIn(name, page.actions)

    def test_a_save_control_that_does_more_than_save_is_never_pressed(self) -> None:
        for name in ("Save and accept", "Save all", "Confirm purchase", "Tout valider"):
            with self.subTest(name=name):
                page = ConsentPage(chosen={"publicité": "refuse"}, save=name)
                modals, _, _ = guard(page)

                check = asyncio.run(modals.before(WORKSPACE, TAB))

                assert check.open is not None
                self.assertIsNone(page.saved)
                self.assertNotIn(name, page.actions)

    def test_a_refuse_radio_without_an_accepting_twin_is_not_pressed(self) -> None:
        page = ConsentPage(
            chosen={"publicité": "refuse"},
            extra=(("radio", "Decline invitation", ()),),
        )
        modals, _, _ = guard(page)

        asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertNotIn("Decline invitation", page.actions)
        self.assertEqual("refused", page.saved)

    def test_a_half_done_consent_dialog_is_finished_by_refusing_every_purpose(
        self,
    ) -> None:
        page = ConsentPage(chosen={"publicité": "refuse"})
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertIsNone(check.open)
        self.assertEqual("refused", page.saved)
        self.assertEqual(
            [
                "Refuser mesure d'audience",
                "Refuser personnalisation des contenus",
                SAVE,
            ],
            page.actions,
        )
        self.assertEqual(1, len(check.dismissed))

    def test_an_accepted_purpose_is_switched_to_refused_before_saving(self) -> None:
        page = ConsentPage(chosen={"publicité": "accept"})
        modals, _, _ = guard(page)

        asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertEqual("refused", page.saved)
        self.assertNotIn(NOTICE_ACCEPT, page.actions)
        self.assertFalse(any(action.startswith("Accepter") for action in page.actions))

    def test_consent_is_never_saved_while_a_purpose_stays_accepted(self) -> None:
        page = ConsentPage(
            chosen={"publicité": "accept"}, sticky=frozenset({"publicité"})
        )
        modals, engine, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        assert check.open is not None
        self.assertIsNone(page.saved)
        self.assertNotIn(SAVE, page.actions)
        reject_ref = asyncio.run(modals.close_ref(WORKSPACE, TAB, check.open))
        assert reject_ref is not None
        self.assertIs(
            page.target(NOTICE_REJECT),
            engine.active_refs(WORKSPACE, TAB)[reject_ref],
        )
        self.assertEqual(
            {
                "role": "dialog",
                "name": "Gestion du consentement",
                "inert": 40,
                "reject": reject_ref,
            },
            describe_modal(check.open, reject_ref),
        )
        again = asyncio.run(modals.before(WORKSPACE, TAB))
        self.assertIsNotNone(again.open)
        self.assertEqual(page.actions.count(page.actions[0]), 1)

    def test_a_consent_dialog_is_left_to_the_consent_handler(self) -> None:
        page = ModalPage(
            node("heading", "We value your privacy"),
            node("button", "Accept all"),
            node("button", "Close"),
        )
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        assert check.open is not None
        self.assertTrue(check.open.consent)
        self.assertEqual([], page.actions)

    def test_a_dialog_holding_a_vendor_challenge_frame_is_left_open(self) -> None:
        for url, kept in (
            ("https://newassets.hcaptcha.com/captcha/v1/frame/challenge", True),
            ("https://static.geetest.com/v4/geetest_box.html", True),
            ("https://www.youtube.com/embed/clip", False),
        ):
            with self.subTest(url=url):
                page = ModalPage(
                    node("heading", "Verify"),
                    ObservationFrame(
                        ObservationDocument((node("button", "Skip"),)), url=url
                    ),
                    node("button", "Close"),
                )
                modals, _, _ = guard(page)

                check = asyncio.run(modals.before(WORKSPACE, TAB))

                self.assertEqual(kept, check.open is not None)
                self.assertEqual(kept, page.open)
                self.assertEqual(not kept, bool(check.dismissed))

    def test_a_native_modal_without_a_close_control_is_dismissed_with_escape(
        self,
    ) -> None:
        page = ModalPage(node("heading", "Tip of the day"), escapable=True)
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertEqual(1, len(check.dismissed))
        self.assertEqual([("press", "Escape")], page.actions)

    def test_a_modal_the_agent_opened_is_kept(self) -> None:
        page = promotion()
        modals, _, _ = guard(page)
        opened = asyncio.run(modals.inspect(WORKSPACE, TAB))
        assert opened is not None

        modals.keep(WORKSPACE, TAB, opened)
        check = asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertIsNotNone(check.open)
        self.assertEqual([], page.actions)

    def test_a_command_acting_inside_a_promotion_leaves_it_to_that_command(
        self,
    ) -> None:
        page = promotion()
        modals, _, _ = guard(page)

        check = asyncio.run(
            modals.before(WORKSPACE, TAB, acting_on=page.dialog.children[2].target)
        )

        assert check.open is not None
        self.assertEqual("Fastfolio has a Discord", check.open.name)
        self.assertEqual((), check.dismissed)
        self.assertEqual([], page.actions)

    def test_a_target_inside_a_dismissed_promotion_names_it(self) -> None:
        page = promotion()
        modals, _, _ = guard(page)
        close = page.dialog.children[2].target

        dismissing = asyncio.run(modals.before(WORKSPACE, TAB))
        later = asyncio.run(modals.before(WORKSPACE, TAB, acting_on=close))
        elsewhere = asyncio.run(
            modals.before(WORKSPACE, TAB, acting_on=page.behind.target)
        )

        self.assertIsNone(dismissing.holding)
        assert later.holding is not None
        self.assertEqual("Fastfolio has a Discord", later.holding.name)
        self.assertIsNone(elsewhere.holding)
        modals.forget_tab(TAB)
        self.assertIsNone(
            asyncio.run(modals.before(WORKSPACE, TAB, acting_on=close)).holding
        )

    def test_a_promotion_that_opens_again_is_no_longer_counted_dismissed(
        self,
    ) -> None:
        page = promotion()
        modals, _, _ = guard(page)
        close = page.dialog.children[2].target
        asyncio.run(modals.before(WORKSPACE, TAB))
        page.open = True

        reopened = asyncio.run(modals.before(WORKSPACE, TAB, dismiss=False))
        page.open = False
        after = asyncio.run(modals.before(WORKSPACE, TAB, acting_on=close))

        self.assertIsNotNone(reopened.open)
        self.assertIsNone(after.holding)

    def test_a_dismissal_that_fails_is_not_retried(self) -> None:
        page = promotion(closes=False)
        modals, _, _ = guard(page)

        first = asyncio.run(modals.before(WORKSPACE, TAB))
        second = asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertEqual((), first.dismissed)
        self.assertIsNotNone(first.open)
        self.assertIsNotNone(second.open)
        self.assertEqual(1, len(page.actions))

    def test_reporting_only_never_acts(self) -> None:
        page = promotion()
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB, dismiss=False))

        self.assertIsNotNone(check.open)
        self.assertEqual([], page.actions)

    def test_the_observation_after_a_modal_closes_waits_for_the_page_behind_it(
        self,
    ) -> None:
        page = waitlist()
        modals, _, clock = guard(page)
        asyncio.run(modals.before(WORKSPACE, TAB))
        page.open = False
        page.residue_polls = 5

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertIsNone(check.open)
        self.assertEqual(0, page.residue_polls)
        self.assertAlmostEqual(0.4, clock.now)

    def test_the_wait_for_the_page_behind_is_bounded(self) -> None:
        page = waitlist()
        modals, _, clock = guard(page)
        asyncio.run(modals.before(WORKSPACE, TAB))
        page.open = False
        page.residue_polls = 1000

        asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertAlmostEqual(2.0, clock.now)

    def test_a_page_without_modals_is_checked_with_one_probe(self) -> None:
        page = promotion()
        page.open = False
        modals, _, _ = guard(page)

        check = asyncio.run(modals.before(WORKSPACE, TAB))

        self.assertIsNone(check.open)
        self.assertEqual(1, page.inertness_calls)

    def test_the_close_control_gets_a_ref(self) -> None:
        page = waitlist()
        modals, engine, _ = guard(page)
        check = asyncio.run(modals.before(WORKSPACE, TAB))
        assert check.open is not None

        close_ref = asyncio.run(modals.close_ref(WORKSPACE, TAB, check.open))
        again = asyncio.run(modals.close_ref(WORKSPACE, TAB, check.open))

        assert close_ref is not None
        self.assertEqual(close_ref, again)
        self.assertIs(
            page.dialog.children[3].target,
            engine.active_refs(WORKSPACE, TAB)[close_ref],
        )
        self.assertEqual(
            {
                "role": "dialog",
                "name": "Join the waitlist",
                "inert": 4,
                "close": close_ref,
            },
            describe_modal(check.open, close_ref),
        )


class ModalNoticeTests(unittest.TestCase):
    def test_an_open_modal_names_its_close_control(self) -> None:
        self.assertEqual(
            'dialog "Sign up" is open and 12 controls behind it are inert; '
            "close it with: betake click @e9",
            modal_notice(
                {"role": "dialog", "name": "Sign up", "inert": 12, "close": "@e9"}
            ),
        )

    def test_a_modal_without_a_close_control_says_so(self) -> None:
        self.assertEqual(
            'alertdialog "Saving" is open and 1 control behind it is inert; '
            "it has no close control",
            modal_notice({"role": "alertdialog", "name": "Saving", "inert": 1}),
        )

    def test_a_consent_dialog_names_its_reject_control(self) -> None:
        self.assertEqual(
            'dialog "Cookies" is open and 3 controls behind it are inert; '
            "refuse consent with: betake click @e4",
            modal_notice(
                {"role": "dialog", "name": "Cookies", "inert": 3, "reject": "@e4"}
            ),
        )

    def test_a_refused_consent_dialog_says_so(self) -> None:
        self.assertEqual(
            'refused consent in dialog "Cookies", which covered the page, '
            "before running the command",
            dismissed_notice(
                {"role": "dialog", "name": "Cookies", "consent": "refused"}
            ),
        )

    def test_a_dismissal_names_the_dialog(self) -> None:
        self.assertEqual(
            'dismissed dialog "Promo", which covered the page, before running the command',
            dismissed_notice({"role": "dialog", "name": "Promo"}),
        )


if __name__ == "__main__":
    unittest.main()
