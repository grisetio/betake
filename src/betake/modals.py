from __future__ import annotations

import dataclasses
import re
from collections import deque
from collections.abc import Collection, Mapping
from dataclasses import dataclass
from typing import Final, cast

from .deadlines import DeadlineClock, engine_timeout_ms
from .driver import DriverInertness, DriverModalCover, SemanticDriver
from .observation import (
    DIALOG_ROLES,
    DescribedElement,
    ObservationEngine,
    ObservationEngineError,
    PageSurvey,
    PreparedFind,
    PreparedSnapshot,
)
from .page_classifier import challenge_frame_vendor
from .protocol import ProtocolError
from .read_refs import FIELD_ROLES
from .registry import (
    CONSENT_HANDLER_QUIET_MS,
    CONSENT_HANDLER_WAIT_MS,
    MODAL_POLL_MS,
    MODAL_RELEASE_MS,
    TARGET_READY_GRACE_MS,
)

CLOSE_NAME: Final = re.compile(
    r"(?:close|dismiss)(?: (?:this )?(?:dialog|modal|popup|pop-up|banner|window|"
    r"message|notification|overlay))?|no,? thanks|not now|maybe later|"
    r"fermer(?: (?:la (?:fenêtre|boîte de dialogue|bannière|notification)|"
    r"le message|la fenêtre modale)| et revenir .+)?|"
    r"non,? merci|plus tard|pas maintenant|"
    r"(?:(?:dialog|fenster|hinweis|banner|meldung) )?schlie(?:ß|ss)en|"
    r"nein,? danke|(?:vielleicht )?später|jetzt nicht|nicht jetzt|"
    r"cerrar(?: (?:la )?(?:ventana|diálogo|mensaje|aviso|banner))?|"
    r"no,? gracias|ahora no|(?:quizás )?más tarde|"
    r"chiudi(?: (?:la )?(?:finestra|finestra di dialogo|messaggio|avviso|banner))?|"
    r"no,? grazie|non ora|(?:forse )?più tardi|[×✕✖✗xX]",
    re.IGNORECASE,
)
CONSENT_WORDS: Final = re.compile(r"cookie|consent|privacy|gdpr", re.IGNORECASE)
CONSENT_TOPIC: Final = re.compile(
    r"cookie|consent|consenso|einwilligung|tracking|tracker|traceur|gdpr|rgpd|dsgvo|"
    r"privacy|vie privée|datenschutz|privatsphäre|privacidad",
    re.IGNORECASE,
)
CONSENT_CONTROL_WORDS: Final = re.compile(
    r"cookie|consent|consenso|einwilligung|tracking|tracker|traceur|gdpr|rgpd|dsgvo",
    re.IGNORECASE,
)
REFUSE_WORD: Final = (
    r"(?:reject|decline|refuse|deny|disagree|refuser|ablehnen|rechazar|rifiuta)"
)
ACCEPT_VERB: Final = (
    r"(?:accept|agree|allow|accepter|autoriser|akzeptieren|zulassen|erlauben|"
    r"aceptar|permitir|accetta|consenti)"
)
EVERY: Final = r"(?: (?:all|tout|tous|alle|todo|todas|todos|tutto|tutti))"
COOKIES: Final = (
    r"(?: (?:(?:all |optional |non-essential |additional )?cookies|les cookies|"
    r"tous les cookies|todas las cookies|tutti i cookie|(?:alle |optionale )?cookies))"
)
AND_CLOSE: Final = (
    r"(?: and close| et fermer| und schlie(?:ß|ss)en| y cerrar| e chiudi)"
)
DATA_PROCESSING: Final = (
    r"(?: to)?(?: (?:our|notre|unsere|unserer|nuestro|il nostro))? "
    r"(?:data processing|traitement des données|datenverarbeitung|"
    r"tratamiento de (?:los )?datos|trattamento dei dati)"
)
REJECT_NAME: Final = re.compile(
    rf"(?:{REFUSE_WORD}|tout refuser|alle ablehnen|rechazar todo|rifiuta tutto)"
    rf"{EVERY}?{COOKIES}?{AND_CLOSE}?|"
    rf"{REFUSE_WORD} ?: {REFUSE_WORD}{DATA_PROCESSING}{AND_CLOSE}?|"
    r"continue without accepting|continuer sans accepter|continua senza accettare|"
    r"(?:use )?(?:only )?(?:necessary|essential) cookies only|"
    r"only (?:necessary|essential)(?: cookies)?|"
    r"nur (?:notwendige|essenzielle|erforderliche)(?: cookies)?",
    re.IGNORECASE,
)
ACCEPT_ALL_NAME: Final = re.compile(
    rf"{ACCEPT_VERB}{EVERY}{COOKIES}?{AND_CLOSE}?|"
    r"tout accepter|alle akzeptieren|alle zulassen|alle erlauben|aceptar todo|"
    r"accetta tutto|"
    rf"{ACCEPT_VERB} ?: {ACCEPT_VERB}{DATA_PROCESSING}{AND_CLOSE}?",
    re.IGNORECASE,
)
PREFERENCES_NAME: Final = re.compile(
    r"(?:(?:manage|customi[sz]e|change|adjust)(?: (?:my|your))? )?"
    r"(?:(?:cookie|consent|privacy) )?(?:preferences|settings|choices|options)|"
    r"more options|plus d'options|personnaliser|paramétrer|paramètres|"
    r"gérer (?:mes|les|vos) (?:choix|préférences|options)|einstellungen|anpassen|"
    r"mehr optionen|configurar|personalizar|más opciones|personalizza|"
    r"gestisci (?:le )?(?:preferenze|opzioni)|più opzioni",
    re.IGNORECASE,
)
REFUSE_VERB: Final = re.compile(REFUSE_WORD, re.IGNORECASE)
PURPOSE_CHOICE: Final = re.compile(
    rf"(?P<verb>{REFUSE_WORD}|{ACCEPT_VERB}) (?P<purpose>.+)", re.IGNORECASE
)
OFF_CHOICE: Final = re.compile(
    rf"{REFUSE_WORD}(?: .+)?|no|non|nein|off|aus|désactivé|deaktiviert|desactivado|"
    r"disattivato",
    re.IGNORECASE,
)
ACCEPT_WORDS: Final = re.compile(
    r"(?<!sans )(?<!without )(?<!senza )"
    r"\b(?:accept|akzept|acept|accett|agree|allow|autoris|zustimm|erlaub|zulass|"
    r"einverstanden|consenti|d'accord|de acuerdo|d'accordo)",
    re.IGNORECASE,
)
SAVE_NAME: Final = re.compile(
    r"save(?: (?:my |your )?(?:choices|preferences|settings|selection))?"
    r"(?: (?:and|&) (?:close|exit|continue))?|"
    r"confirm (?:my |your )?(?:choices|preferences|selection)(?: (?:and|&) close)?|"
    r"enregistrer(?: (?:vos|mes|les) (?:préférences|choix|paramètres))?"
    r"(?: et (?:fermer|quitter|continuer))?|"
    r"(?:valider|confirmer) (?:vos |mes |les |la )?"
    r"(?:choix|préférences|sélection|paramètres)(?: et fermer)?|"
    r"(?:(?:auswahl|einstellungen|präferenzen) )?speichern"
    r"(?: und schlie(?:ß|ss)en)?|auswahl bestätigen|"
    r"guardar(?: (?:mis |las |la )?(?:preferencias|configuración|selección))?"
    r"(?: y (?:cerrar|salir))?|"
    r"confirmar (?:mis |las |la )?(?:preferencias|selección)|"
    r"salva(?: (?:le )?(?:preferenze|impostazioni|scelte))?(?: e (?:chiudi|esci))?|"
    r"conferma (?:le )?(?:scelte|preferenze|selezione)",
    re.IGNORECASE,
)
CLOSE_ROLES: Final = ("button", "link")
CONSENT_TOGGLE_ROLES: Final = ("checkbox", "switch", "menuitemcheckbox")
CONSENT_CONTROL_ROLES: Final = ("button", "radio", *CONSENT_TOGGLE_ROLES)
CHOICE_STATES: Final = ("checked", "checked=mixed", "pressed", "pressed=mixed")
TYPED_FIELD_ROLES: Final = FIELD_ROLES - {"radio", *CONSENT_TOGGLE_ROLES}
CONSENT_CONTROLS_NEEDED: Final = 2
RELEASE_RESERVE_MS: Final = 500
CONSENT_ACT_RESERVE_MS: Final = MODAL_RELEASE_MS + TARGET_READY_GRACE_MS
REMEMBERED_DISMISSALS: Final = 4

type TabKey = tuple[str, str]
type ModalIdentity = tuple[str, str | None]


@dataclass(frozen=True)
class Modal:
    dialog: DescribedElement
    name: str | None
    inert_controls: int
    close: DescribedElement | None
    holds_fields: bool
    escapable: bool
    consent: bool
    token: tuple[int, int, int]
    inside: tuple[DescribedElement, ...] = ()
    challenge_vendor: str | None = None
    refusal: Refusal | None = None

    @property
    def identity(self) -> ModalIdentity:
        return (self.dialog.descriptor.role, self.name)

    @property
    def offered(self) -> DescribedElement | None:
        if self.refusal is not None and self.refusal.reject is not None:
            return self.refusal.reject
        return self.close

    @property
    def refusable(self) -> bool:
        return (
            self.refusal is not None
            and self.challenge_vendor is None
            and self.refusal.actionable
        )

    @property
    def dismissible(self) -> bool:
        return (
            not self.holds_fields
            and not self.consent
            and self.challenge_vendor is None
            and (self.close is not None or self.escapable)
        )


@dataclass(frozen=True)
class Refusal:
    reject: DescribedElement | None
    options: tuple[DescribedElement, ...]
    accepting: bool
    choices: int
    save: DescribedElement | None
    layers: tuple[object, ...]

    @property
    def settled(self) -> bool:
        return self.choices > 0 and not self.accepting and not self.options

    @property
    def actionable(self) -> bool:
        return (
            self.reject is not None
            or bool(self.options)
            or (self.settled and self.save is not None)
        )


@dataclass(frozen=True)
class ModalCheck:
    open: Modal | None = None
    dismissed: tuple[Modal, ...] = ()
    holding: Modal | None = None


def describe_modal(modal: Modal, close_ref: str | None) -> dict[str, object]:
    row: dict[str, object] = {
        "role": modal.dialog.descriptor.role,
        "name": modal.name,
        "inert": modal.inert_controls,
    }
    if close_ref is not None:
        row["reject" if modal.offered is not modal.close else "close"] = close_ref
    return row


def describe_dismissed(modal: Modal) -> dict[str, object]:
    row: dict[str, object] = {"role": modal.dialog.descriptor.role, "name": modal.name}
    if modal.refusable:
        row["consent"] = "refused"
    return row


def _unmarked() -> None:
    return None


def _blocking(state: DriverInertness) -> bool:
    return any(cover is not None for cover in state.dialogs)


class ModalGuard:
    def __init__(
        self,
        driver: SemanticDriver,
        observations: ObservationEngine,
        clock: DeadlineClock,
        *,
        release_ms: int = MODAL_RELEASE_MS,
        poll_ms: int = MODAL_POLL_MS,
        consent_quiet_ms: int = CONSENT_HANDLER_QUIET_MS,
        consent_wait_ms: int = CONSENT_HANDLER_WAIT_MS,
    ) -> None:
        self._driver = driver
        self._observations = observations
        self._clock = clock
        self._release_ms = release_ms
        self._poll_ms = poll_ms
        self._consent_quiet_ms = consent_quiet_ms
        self._consent_wait_ms = consent_wait_ms
        self._covered: set[TabKey] = set()
        self._kept: dict[TabKey, set[ModalIdentity]] = {}
        self._held_under: dict[TabKey, dict[ModalIdentity, frozenset[str]]] = {}
        self._checked: dict[str, tuple[str, Modal | None]] = {}
        self._dismissed: dict[TabKey, deque[Modal]] = {}

    def keep(self, workspace_id: str, tab_id: str, modal: Modal) -> None:
        self._kept.setdefault((workspace_id, tab_id), set()).add(modal.identity)

    def opened_over(
        self, workspace_id: str, tab_id: str, modal: Modal, held: Collection[str]
    ) -> None:
        self._held_under.setdefault((workspace_id, tab_id), {})[modal.identity] = (
            frozenset(held)
        )

    def held_under(
        self, workspace_id: str, tab_id: str, modal: Modal
    ) -> frozenset[str] | None:
        return self._held_under.get((workspace_id, tab_id), {}).get(modal.identity)

    def checked(self, workspace_id: str) -> tuple[str, Modal | None] | None:
        return self._checked.get(workspace_id)

    def forget_tab(self, tab_id: str) -> None:
        self._covered = {key for key in self._covered if key[1] != tab_id}
        for key in [key for key in self._kept if key[1] == tab_id]:
            del self._kept[key]
        for key in [key for key in self._held_under if key[1] == tab_id]:
            del self._held_under[key]
        for key in [key for key in self._dismissed if key[1] == tab_id]:
            del self._dismissed[key]
        for workspace_id in [
            workspace_id
            for workspace_id, (known_tab, _) in self._checked.items()
            if known_tab == tab_id
        ]:
            del self._checked[workspace_id]

    def forget_workspace(self, workspace_id: str) -> None:
        self._covered = {key for key in self._covered if key[0] != workspace_id}
        for key in [key for key in self._kept if key[0] == workspace_id]:
            del self._kept[key]
        for key in [key for key in self._held_under if key[0] == workspace_id]:
            del self._held_under[key]
        for key in [key for key in self._dismissed if key[0] == workspace_id]:
            del self._dismissed[key]
        self._checked.pop(workspace_id, None)

    async def before(
        self,
        workspace_id: str,
        tab_id: str,
        *,
        dismiss: bool = True,
        acting_on: object | None = None,
    ) -> ModalCheck:
        key = (workspace_id, tab_id)
        self._checked[workspace_id] = (tab_id, None)
        modal = await self.inspect(workspace_id, tab_id)
        if modal is None:
            await self.release(workspace_id, tab_id)
            return ModalCheck(holding=await self._holder(key, acting_on))
        self._reopened(key, modal)
        self._checked[workspace_id] = (tab_id, modal)
        if (
            not dismiss
            or not (modal.dismissible or modal.refusable)
            or modal.identity in self._kept.get(key, set())
            or (acting_on is not None and await self._holds(tab_id, modal, acting_on))
        ):
            return ModalCheck(open=modal)
        if modal.refusable:
            current, unattended = await self._unattended(workspace_id, tab_id, modal)
            self._checked[workspace_id] = (tab_id, current)
            if current is None:
                await self.release(workspace_id, tab_id)
                return ModalCheck(holding=await self._holder(key, acting_on))
            if not unattended:
                return ModalCheck(open=current)
            modal = current
        self.keep(workspace_id, tab_id, modal)
        if modal.refusable:
            if not await self._refused(workspace_id, tab_id, modal):
                return ModalCheck(open=modal)
        elif modal.close is not None:
            await self._driver.click(
                tab_id, target=modal.close.target, mark_visible_input=_unmarked
            )
        else:
            await self._driver.press(
                tab_id, "Escape", target=None, mark_visible_input=_unmarked
            )
        if not await self._released(tab_id, modal.dialog.target):
            return ModalCheck(open=modal)
        self._kept.get(key, set()).discard(modal.identity)
        self._dismissed.setdefault(key, deque(maxlen=REMEMBERED_DISMISSALS)).append(
            modal
        )
        remaining = await self.inspect(workspace_id, tab_id)
        self._checked[workspace_id] = (tab_id, remaining)
        return ModalCheck(
            open=remaining,
            dismissed=(modal,),
            holding=None
            if remaining is not None
            else await self._holder(key, acting_on),
        )

    async def _unattended(
        self, workspace_id: str, tab_id: str, modal: Modal
    ) -> tuple[Modal | None, bool]:
        budget_ms = min(
            self._consent_wait_ms, max(0, engine_timeout_ms() - CONSENT_ACT_RESERVE_MS)
        )
        give_up_at = self._clock.time() + budget_ms / 1000
        quiet_since: float | None = None
        current: Modal | None = modal
        while True:
            now = self._clock.time()
            if await self._driver.consent_handler_busy(tab_id):
                quiet_since = None
            else:
                quiet_since = now if quiet_since is None else quiet_since
                if now - quiet_since >= self._consent_quiet_ms / 1000:
                    return current, True
            if now >= give_up_at:
                return current, False
            await self._clock.sleep_until(min(give_up_at, now + self._poll_ms / 1000))
            current = await self.inspect(workspace_id, tab_id)
            if (
                current is None
                or current.identity != modal.identity
                or not current.refusable
            ):
                return current, False

    async def _refused(self, workspace_id: str, tab_id: str, modal: Modal) -> bool:
        refusal = modal.refusal
        assert refusal is not None
        try:
            reject = refusal.reject
            if (
                reject is not None
                and "disabled" not in reject.states
                and not await self._layered(tab_id, refusal, reject)
            ):
                await self._press(tab_id, reject)
                return True
            if not refusal.options and not refusal.settled:
                return False
            for option in refusal.options:
                await self._press(tab_id, option)
            current = await self.inspect(workspace_id, tab_id)
            if current is None:
                return True
            left = current.refusal
            if left is None or not left.settled or left.save is None:
                return False
            await self._press(tab_id, left.save)
        except ProtocolError:
            return False
        return True

    async def _press(self, tab_id: str, element: DescribedElement) -> None:
        await self._driver.click(
            tab_id, target=element.target, mark_visible_input=_unmarked
        )

    async def _layered(
        self, tab_id: str, refusal: Refusal, element: DescribedElement
    ) -> bool:
        for layer in refusal.layers:
            behind = await self._driver.behind_dialog(tab_id, layer, [element.target])
            if behind and behind[0]:
                return True
        return False

    def _reopened(self, key: TabKey, modal: Modal) -> None:
        remembered = self._dismissed.get(key)
        if remembered is None:
            return
        kept = [known for known in remembered if known.identity != modal.identity]
        remembered.clear()
        remembered.extend(kept)

    async def _holder(self, key: TabKey, target: object | None) -> Modal | None:
        if target is None:
            return None
        for modal in reversed(self._dismissed.get(key, ())):
            if await self._holds(key[1], modal, target):
                return modal
        return None

    async def _holds(self, tab_id: str, modal: Modal, target: object) -> bool:
        inside = [
            element.target
            for element in (modal.dialog, *modal.inside)
            if element.target is not None
        ]
        matches = await self._driver.same_elements(tab_id, inside, [target])
        return bool(matches) and matches[0] is not None

    async def hides(self, tab_id: str, modal: Modal, target: object) -> bool:
        if modal.dialog.target is None:
            return False
        behind = await self._driver.behind_dialog(tab_id, modal.dialog.target, [target])
        return bool(behind) and behind[0]

    async def close_ref(
        self, workspace_id: str, tab_id: str, modal: Modal
    ) -> str | None:
        offered = modal.offered
        if offered is None:
            return None
        active = self._observations.active_refs(workspace_id, tab_id)
        known = await self._listed_ref(tab_id, active, offered)
        try:
            return self._observations.attach(
                workspace_id,
                tab_id,
                modal.token,
                [offered],
                None if known is None else {0: known},
            )[0]
        except ObservationEngineError:
            return None

    async def include_close[Prepared: (PreparedSnapshot, PreparedFind)](
        self, prepared: Prepared, modal: Modal
    ) -> tuple[Prepared, str | None]:
        offered = modal.offered
        if offered is None:
            return prepared, None
        listed = await self._listed_ref(prepared.tab_id, prepared.refs, offered)
        if listed is not None:
            return prepared, listed
        return self._observations.include(prepared, offered)

    async def _listed_ref(
        self, tab_id: str, refs: Mapping[str, object], element: DescribedElement
    ) -> str | None:
        listed = list(refs)
        if not listed:
            return None
        matches = await self._driver.same_elements(
            tab_id, [refs[ref] for ref in listed], [element.target]
        )
        index = matches[0] if matches else None
        return None if index is None else listed[index]

    async def inspect(self, workspace_id: str, tab_id: str) -> Modal | None:
        key = (workspace_id, tab_id)
        if not _blocking(await self._driver.inertness(tab_id)):
            self._uncovered(key)
            return None
        survey = await self._observations.survey(workspace_id, tab_id)
        dialogs = [
            element
            for element in survey.elements
            if element.descriptor.role in DIALOG_ROLES and element.target is not None
        ]
        if not dialogs:
            return None
        state = await self._driver.inertness(
            tab_id, dialogs=[dialog.target for dialog in dialogs]
        )
        blocking = [
            (dialog, cover)
            for dialog, cover in zip(dialogs, state.dialogs, strict=True)
            if cover is not None
        ]
        if not blocking:
            self._uncovered(key)
            return None
        dialog, cover = blocking[-1]
        self._covered.add(key)
        inside = await self._observations.survey(
            workspace_id, tab_id, target=dialog.target
        )
        modal = _modal(dialog, cover, inside, survey)
        if not modal.consent:
            return modal
        layers = [
            (
                other,
                await self._observations.survey(
                    workspace_id, tab_id, target=other.target
                ),
            )
            for other, _ in blocking[:-1]
        ]
        return dataclasses.replace(modal, refusal=_refusal([*layers, (dialog, inside)]))

    async def release(self, workspace_id: str, tab_id: str) -> bool:
        key = (workspace_id, tab_id)
        if key not in self._covered:
            return False
        self._covered.discard(key)
        await self._released(tab_id, None)
        return True

    def _uncovered(self, key: TabKey) -> None:
        self._kept.pop(key, None)
        self._held_under.pop(key, None)

    def set_aside(self, workspace_id: str, tab_id: str) -> None:
        self._covered.discard((workspace_id, tab_id))

    async def _released(self, tab_id: str, dialog: object | None) -> bool:
        budget_ms = min(
            self._release_ms, max(0, engine_timeout_ms() - RELEASE_RESERVE_MS)
        )
        give_up_at = self._clock.time() + budget_ms / 1000
        while True:
            state = await self._driver.inertness(
                tab_id, dialogs=() if dialog is None else (dialog,)
            )
            gone = dialog is None or state.dialogs[0] is None
            if gone and (
                state.inert_controls == 0 or (dialog is None and _blocking(state))
            ):
                return True
            now = self._clock.time()
            if now >= give_up_at:
                return gone
            await self._clock.sleep_until(min(give_up_at, now + self._poll_ms / 1000))


def _modal(
    dialog: DescribedElement,
    cover: DriverModalCover,
    inside: PageSurvey,
    survey: PageSurvey,
) -> Modal:
    controls = [
        element
        for element in inside.elements
        if element.descriptor.role not in DIALOG_ROLES
    ]
    heading = next(
        (
            element.descriptor.name
            for element in controls
            if element.descriptor.role == "heading" and element.descriptor.name
        ),
        None,
    )
    name = dialog.descriptor.name or heading
    close = min(
        (
            element
            for element in controls
            if element.target is not None
            and element.descriptor.role in CLOSE_ROLES
            and element.descriptor.name is not None
            and CLOSE_NAME.fullmatch(element.descriptor.name.strip())
        ),
        key=lambda element: CLOSE_ROLES.index(element.descriptor.role),
        default=None,
    )
    names = [name, *(element.descriptor.name for element in controls)]
    return Modal(
        dialog=dialog,
        name=name,
        inert_controls=cover.inert_controls,
        close=close,
        holds_fields=any(
            element.descriptor.role in FIELD_ROLES for element in controls
        ),
        escapable=cover.escapable,
        consent=any(text is not None and CONSENT_WORDS.search(text) for text in names),
        token=survey.token,
        inside=inside.elements,
        challenge_vendor=next(
            filter(None, map(challenge_frame_vendor, inside.frame_urls)), None
        ),
    )


def _refusal(layers: list[tuple[DescribedElement, PageSurvey]]) -> Refusal | None:
    surveyed = [(dialog, _named_controls(survey)) for dialog, survey in layers]
    consenting = [
        (dialog, controls)
        for dialog, controls in surveyed
        if _consent_controls(controls) >= CONSENT_CONTROLS_NEEDED
    ]
    if (
        not consenting
        or consenting[-1][0] is not layers[-1][0]
        or not any(_topical(dialog, controls) for dialog, controls in consenting)
    ):
        return None
    controls = [
        element
        for _, inside in consenting
        for element in inside
        if element.descriptor.role not in DIALOG_ROLES
    ]
    if any(element.descriptor.role in TYPED_FIELD_ROLES for element in controls):
        return None
    actionable = [element for element in controls if element.target is not None]
    rejects = [
        element
        for element in actionable
        if element.descriptor.role in CLOSE_ROLES
        and _names(element, REJECT_NAME)
        and not _accepts(element)
    ]
    choices = [
        element
        for element in actionable
        if "disabled" not in element.states
        and (
            element.descriptor.role in ("radio", *CONSENT_TOGGLE_ROLES)
            or any(state.startswith("pressed") for state in element.states)
        )
    ]
    saves = [
        element
        for element in actionable
        if element.descriptor.role == "button"
        and _names(element, SAVE_NAME)
        and not _accepts(element)
    ]
    return Refusal(
        reject=rejects[0] if len(rejects) == 1 else None,
        options=_refuse_options(choices),
        accepting=any(_on(element) and not _off(element) for element in choices),
        choices=len(choices),
        save=saves[0] if len(saves) == 1 else None,
        layers=tuple(dialog.target for dialog, _ in layers),
    )


def _named_controls(survey: PageSurvey) -> list[DescribedElement]:
    return [
        element for element in survey.elements if element.descriptor.name is not None
    ]


def _consent_controls(controls: list[DescribedElement]) -> int:
    return sum(
        element.descriptor.role in CONSENT_CONTROL_ROLES
        and (
            CONSENT_CONTROL_WORDS.search(cast("str", element.descriptor.name))
            is not None
            or _names(element, REJECT_NAME)
            or _names(element, ACCEPT_ALL_NAME)
            or _names(element, PREFERENCES_NAME)
            or (element.descriptor.role != "button" and _names(element, PURPOSE_CHOICE))
        )
        for element in controls
    )


def _topical(dialog: DescribedElement, controls: list[DescribedElement]) -> bool:
    heading = next(
        (
            element.descriptor.name
            for element in controls
            if element.descriptor.role == "heading"
        ),
        None,
    )
    return any(
        text is not None and CONSENT_TOPIC.search(text) is not None
        for text in (dialog.descriptor.name, heading)
    )


def _refuse_options(
    choices: list[DescribedElement],
) -> tuple[DescribedElement, ...]:
    radios = [
        (element, choice)
        for element in choices
        if element.descriptor.role == "radio"
        and (choice := PURPOSE_CHOICE.fullmatch(_normalized(element))) is not None
    ]
    sides: dict[str, set[bool]] = {}
    for _, choice in radios:
        sides.setdefault(choice["purpose"].casefold(), set()).add(_refuses(choice))
    return tuple(
        element
        for element, choice in radios
        if _refuses(choice)
        and sides[choice["purpose"].casefold()] == {True, False}
        and "checked" not in element.states
        and not _accepts(element)
    )


def _refuses(choice: re.Match[str]) -> bool:
    return REFUSE_VERB.fullmatch(choice["verb"]) is not None


def _on(element: DescribedElement) -> bool:
    return any(state in CHOICE_STATES for state in element.states)


def _off(element: DescribedElement) -> bool:
    return (
        element.descriptor.role == "radio"
        and _names(element, OFF_CHOICE)
        and not _accepts(element)
    )


def _accepts(element: DescribedElement) -> bool:
    return ACCEPT_WORDS.search(_normalized(element)) is not None


def _normalized(element: DescribedElement) -> str:
    return " ".join((element.descriptor.name or "").split())


def _names(element: DescribedElement, pattern: re.Pattern[str]) -> bool:
    return (
        element.descriptor.name is not None
        and pattern.fullmatch(_normalized(element)) is not None
    )
