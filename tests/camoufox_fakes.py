from __future__ import annotations

import re
from collections.abc import Callable, Mapping, Sequence
from typing import Any

from live_web.camoufox_driver import (
    CamoufoxElement,
    CamoufoxFrame,
    CamoufoxHandle,
    CamoufoxKeyboard,
    CamoufoxLocator,
    CamoufoxMouse,
    CamoufoxPage,
)


class ElementStub:
    async def content_frame(self) -> CamoufoxFrame | None:
        raise NotImplementedError

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        raise NotImplementedError

    async def evaluate_handle(
        self, expression: str, arg: object | None = None
    ) -> CamoufoxHandle:
        raise NotImplementedError

    async def query_selector_all(self, selector: str) -> list[CamoufoxElement]:
        raise NotImplementedError

    async def query_selector(self, selector: str) -> CamoufoxElement | None:
        raise NotImplementedError

    async def screenshot(
        self, *, type: str, scale: str, timeout: float | None = None
    ) -> bytes:
        raise NotImplementedError

    async def click(
        self,
        *,
        timeout: float | None = None,
        trial: bool | None = None,
        position: Mapping[str, float] | None = None,
    ) -> None:
        raise NotImplementedError

    async def hover(
        self, *, timeout: float | None = None, trial: bool | None = None
    ) -> None:
        raise NotImplementedError

    async def check(
        self, *, timeout: float | None = None, trial: bool | None = None
    ) -> None:
        raise NotImplementedError

    async def uncheck(
        self, *, timeout: float | None = None, trial: bool | None = None
    ) -> None:
        raise NotImplementedError

    async def wait_for_element_state(
        self, state: str, *, timeout: float | None = None
    ) -> None:
        raise NotImplementedError

    async def fill(self, value: str, *, timeout: float | None = None) -> None:
        raise NotImplementedError

    async def type(self, text: str, *, timeout: float | None = None) -> None:
        raise NotImplementedError

    async def press(self, key: str, *, timeout: float | None = None) -> None:
        raise NotImplementedError

    async def select_option(
        self, value: str, *, timeout: float | None = None
    ) -> Sequence[str]:
        raise NotImplementedError

    async def set_input_files(
        self, files: Mapping[str, object], *, timeout: float | None = None
    ) -> None:
        raise NotImplementedError

    async def bounding_box(self) -> Mapping[str, float] | None:
        raise NotImplementedError

    async def scroll_into_view_if_needed(self, *, timeout: float | None = None) -> None:
        raise NotImplementedError


class LocatorStub:
    async def all(self) -> Sequence[CamoufoxLocator]:
        raise NotImplementedError

    async def element_handle(self, *, timeout: float | None = None) -> CamoufoxElement:
        raise NotImplementedError

    async def element_handles(self) -> list[CamoufoxElement]:
        raise NotImplementedError

    async def aria_snapshot(
        self, *, timeout: float | None = None, depth: int | None = None
    ) -> str:
        raise NotImplementedError

    def get_by_role(
        self, role: str, *, name: str | None = None, exact: bool | None = None
    ) -> CamoufoxLocator:
        raise NotImplementedError


class SemanticLocatorsStub:
    def get_by_role(
        self, role: str, *, name: str | None = None, exact: bool | None = None
    ) -> CamoufoxLocator:
        raise NotImplementedError

    def get_by_label(self, label: str) -> CamoufoxLocator:
        raise NotImplementedError

    def get_by_text(self, text: str | re.Pattern[str]) -> CamoufoxLocator:
        raise NotImplementedError

    def locator(self, selector: str) -> CamoufoxLocator:
        raise NotImplementedError

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        raise NotImplementedError

    async def evaluate_handle(
        self, expression: str, arg: object | None = None
    ) -> CamoufoxHandle:
        raise NotImplementedError


class FrameStub(SemanticLocatorsStub):
    url: str
    parent_frame: CamoufoxFrame | None


class PageStub(SemanticLocatorsStub):
    url: str
    mouse: CamoufoxMouse
    keyboard: CamoufoxKeyboard

    def is_closed(self) -> bool:
        raise NotImplementedError

    def on(self, event: str, handler: Callable[[Any], object]) -> None:
        raise NotImplementedError

    async def opener(self) -> CamoufoxPage | None:
        raise NotImplementedError

    async def title(self) -> str:
        raise NotImplementedError

    async def goto(
        self, url: str, *, wait_until: str, timeout: float | None = None
    ) -> object:
        raise NotImplementedError

    async def go_back(self, *, wait_until: str, timeout: float | None = None) -> object:
        raise NotImplementedError

    async def go_forward(
        self, *, wait_until: str, timeout: float | None = None
    ) -> object:
        raise NotImplementedError

    async def reload(self, *, wait_until: str, timeout: float | None = None) -> object:
        raise NotImplementedError

    async def close(self) -> None:
        raise NotImplementedError

    async def aria_snapshot(self, *, mode: str, timeout: float | None = None) -> str:
        raise NotImplementedError

    async def screenshot(
        self,
        *,
        type: str,
        clip: Mapping[str, float],
        scale: str,
        caret: str,
        timeout: float | None = None,
    ) -> bytes:
        raise NotImplementedError


class ContextStub:
    pages: Sequence[CamoufoxPage]

    def on(self, event: str, handler: Callable[[Any], object]) -> None:
        raise NotImplementedError

    async def cookies(self, urls: str) -> object:
        raise NotImplementedError

    async def new_page(self) -> CamoufoxPage:
        raise NotImplementedError

    async def close(self) -> None:
        raise NotImplementedError


class HandleStub:
    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        raise NotImplementedError

    async def get_properties(self) -> Mapping[str, CamoufoxHandle]:
        raise NotImplementedError

    def as_element(self) -> CamoufoxElement | None:
        raise NotImplementedError

    async def dispose(self) -> None:
        raise NotImplementedError


class MouseStub:
    async def move(self, x: float, y: float) -> None:
        raise NotImplementedError

    async def down(self) -> None:
        raise NotImplementedError

    async def up(self) -> None:
        raise NotImplementedError

    async def wheel(self, delta_x: float, delta_y: float) -> None:
        raise NotImplementedError
