from __future__ import annotations

import dataclasses
import threading
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from .machine_identity import (
    Area,
    Graphics,
    IdentityField,
    MachineIdentity,
    MachineIdentityError,
    Size,
    encoded_identity,
    identity_path,
    inside_repository,
    load_machine_identity,
    source_repository,
)
from .machine_measure import MACHINE_IDENTITY_COMMAND, MeasuredMachine, measure_machine
from .protected_fs import (
    ProtectedPathError,
    ensure_private_directory,
    replace_private_file,
)

LISTED_FONT_CHANGES: Final = 8
VALUE_CHARACTERS: Final = 1024


@dataclass(frozen=True)
class IdentityChange:
    field: IdentityField
    old: str | None
    new: str


@dataclass(frozen=True)
class SetupReport:
    previous: MachineIdentity | None
    identity: MachineIdentity
    built_in_display: bool

    @property
    def changes(self) -> tuple[IdentityChange, ...]:
        return identity_changes(self.previous, self.identity)

    @property
    def set_up(self) -> bool:
        return bool(self.changes) and all(change.old is None for change in self.changes)

    @property
    def notice(self) -> str | None:
        if not self.changes:
            return None
        if self.set_up:
            return (
                f"betake set up this machine's identity: {describe(self.identity)}"
                f"{BUILT_IN_NOTE if self.built_in_display else ''};"
                f" {MACHINE_IDENTITY_COMMAND} shows it"
            )
        listed = "; ".join(
            f"{change.field.value.replace('_', ' ')} {change.old} -> {change.new}"
            for change in self.changes
        )
        return (
            f"this machine changed, so the browser now presents it: {listed};"
            f" {MACHINE_IDENTITY_COMMAND} shows it"
        )


BUILT_IN_NOTE: Final = ", with betake's built-in display as this machine has none"


def _size(size: Size) -> str:
    return f"{size.width}x{size.height}"


def _area(area: Area) -> str:
    return f"{area.left},{area.top} {area.width}x{area.height}"


def _graphics(graphics: Graphics | None) -> str:
    return "none" if graphics is None else f"{graphics.vendor} / {graphics.renderer}"


def describe(identity: MachineIdentity) -> str:
    return (
        f"screen {_size(identity.screen)} at pixel ratio {identity.pixel_ratio},"
        f" colour depth {identity.colour_depth}{' with HDR' if identity.hdr else ''},"
        f" {identity.refresh_rate} Hz, {identity.logical_cores} cores,"
        f" {identity.time_zone}, {', '.join(identity.languages)},"
        f" {len(identity.fonts)} fonts"
    )


def _fonts_change(old: tuple[str, ...], new: tuple[str, ...]) -> str:
    added = sorted(set(new) - set(old))
    removed = sorted(set(old) - set(new))
    parts = [f"{len(new)} fonts"]
    for label, names in (("added", added), ("removed", removed)):
        if names:
            shown = ", ".join(names[:LISTED_FONT_CHANGES])
            more = len(names) - LISTED_FONT_CHANGES
            parts.append(f"{label} {shown}{f' and {more} more' if more > 0 else ''}")
    return "; ".join(parts)


def field_value(identity: MachineIdentity, field: IdentityField) -> str:
    value: object = getattr(identity, field.value)
    if isinstance(value, Size):
        text = _size(value)
    elif isinstance(value, Area):
        text = _area(value)
    elif field is IdentityField.GRAPHICS:
        text = _graphics(identity.graphics)
    elif field is IdentityField.FONTS:
        text = f"{len(identity.fonts)} fonts"
    elif isinstance(value, tuple):
        text = ", ".join(str(item) for item in value)
    elif isinstance(value, bool):
        text = "on" if value else "off"
    else:
        text = str(value)
    return text[:VALUE_CHARACTERS]


def identity_changes(
    old: MachineIdentity | None, new: MachineIdentity
) -> tuple[IdentityChange, ...]:
    changes: list[IdentityChange] = []
    for field in IdentityField:
        if old is not None and getattr(old, field.value) == getattr(new, field.value):
            continue
        if old is not None and field is IdentityField.FONTS:
            changed = _fonts_change(old.fonts, new.fonts)[:VALUE_CHARACTERS]
            changes.append(IdentityChange(field, field_value(old, field), changed))
            continue
        changes.append(
            IdentityChange(
                field,
                None if old is None else field_value(old, field),
                field_value(new, field),
            )
        )
    return tuple(changes)


def setup_text(report: SetupReport, *, applied: bool) -> str:
    graphics = report.identity.graphics
    lines = [
        describe(report.identity) + (BUILT_IN_NOTE if report.built_in_display else ""),
        "graphics: measured when the browser starts"
        if graphics is None
        else f"graphics: {_graphics(graphics)}",
    ]
    if not report.changes:
        lines.append("this machine is unchanged")
    else:
        lines.append(
            "changed: "
            + "; ".join(
                f"{change.field.value.replace('_', ' ')}"
                f"{'' if change.old is None else f' {change.old} ->'} {change.new}"
                for change in report.changes
            )
        )
        lines.append(
            "applied; the browser presents it from its next start"
            if applied
            else "the browser is running, so this applies at its next start;"
            " running sessions keep the current identity"
        )
    return "\n".join(lines)


class MachineSetupError(MachineIdentityError):
    pass


class MachineSetup:
    def __init__(
        self,
        data_dir: Path,
        *,
        measure: Callable[[], MeasuredMachine] = measure_machine,
        repository: Path | None = None,
    ) -> None:
        self._data_dir = data_dir
        self._measure = measure
        self._repository = repository
        self._lock = threading.Lock()
        self._current: MachineIdentity | None = None
        self._built_in_display = False
        self._reports: list[SetupReport] = []

    @property
    def path(self) -> Path:
        return identity_path(self._data_dir)

    def stored(self) -> MachineIdentity | None:
        if not self.path.exists():
            return None
        try:
            return load_machine_identity(self.path)
        except MachineIdentityError as error:
            raise MachineSetupError(
                f"the identity stored at {self.path} cannot be used: {error}; remove"
                f" that file, then run {MACHINE_IDENTITY_COMMAND} to measure this machine again"
            ) from error

    def pending(self) -> SetupReport:
        stored = self.stored()
        measured = self._measure()
        identity = measured.identity(None if stored is None else stored.graphics)
        return SetupReport(stored, identity, measured.display is None)

    def apply(self) -> SetupReport:
        with self._lock:
            report = self.pending()
            if report.changes:
                self._store(report.identity)
                self._reports.append(report)
            self._current = report.identity
            self._built_in_display = report.built_in_display
            return report

    def current(self) -> MachineIdentity:
        with self._lock:
            current = self._current
        return self.apply().identity if current is None else current

    def observe_graphics(self, graphics: Graphics | None) -> None:
        with self._lock:
            current = self._current
            if current is None or current.graphics == graphics:
                return
            identity = dataclasses.replace(current, graphics=graphics)
            self._store(identity)
            self._current = identity
            pending = self._reports[-1] if self._reports else None
            if pending is not None and pending.identity == current:
                self._reports[-1] = dataclasses.replace(pending, identity=identity)
            else:
                self._reports.append(
                    SetupReport(current, identity, self._built_in_display)
                )

    def adopt(self, report: SetupReport) -> None:
        with self._lock:
            self._current = report.identity
            self._built_in_display = report.built_in_display
            self._reports.append(report)

    def take_reports(self) -> tuple[SetupReport, ...]:
        with self._lock:
            reports = tuple(self._reports)
            self._reports.clear()
            return reports

    def _store(self, identity: MachineIdentity) -> None:
        if inside_repository(self._data_dir, self._repository or source_repository()):
            raise MachineSetupError(
                "the data directory lies inside the betake repository, so the"
                " identity could enter version control; set BETAKE_DATA_DIR"
                f" elsewhere, then run {MACHINE_IDENTITY_COMMAND}"
            )
        try:
            ensure_private_directory(self._data_dir)
            ensure_private_directory(self.path.parent)
            replace_private_file(self.path, encoded_identity(identity))
        except (OSError, ProtectedPathError) as error:
            raise MachineSetupError(
                f"the identity cannot be stored safely at {self.path}: {error};"
                f" make its directory owner-only, then run {MACHINE_IDENTITY_COMMAND}"
            ) from error
