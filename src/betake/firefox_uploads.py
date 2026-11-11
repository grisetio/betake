from __future__ import annotations

import asyncio
import base64
import contextlib
from collections.abc import Mapping
from typing import TYPE_CHECKING, Final

from .deadlines import DeadlineExpired, engine_timeout_ms
from .driver import DriverPoint, VisibleInputMarker, invalid_target
from .firefox_page import FirefoxTarget
from .page_activity import PageActivityTracker
from .protocol import ProtocolError
from .protocol.errors import STALE_REF
from .uploads import UploadFile

UPLOAD_EXPERIMENT_FILES: Final = (
    "upload_schema.json",
    "upload_parent.js",
    "upload_actor.sys.mjs",
)
NO_FILE_CHOOSER_DETAIL: Final = (
    "the element is no file input and opened no file chooser"
)
FILE_CHOOSER_WAIT_MS: Final = 3_000
ANSWER_WAIT_MS: Final = 5_000
ANSWER_POLL_SECONDS: Final = 0.1


class FirefoxUploads:
    if TYPE_CHECKING:
        _activity: PageActivityTracker

        async def _call(
            self, method: str, params: Mapping[str, object] | None = None
        ) -> object: ...

        def _handle(self, tab_id: str) -> str: ...

        async def click(
            self,
            tab_id: str,
            *,
            target: object,
            mark_visible_input: VisibleInputMarker,
            point: DriverPoint | None = None,
        ) -> None: ...

    async def upload(
        self,
        tab_id: str,
        file: UploadFile,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        if not isinstance(target, FirefoxTarget):
            raise ProtocolError(STALE_REF, "element is detached")
        place = {"tab": self._handle(tab_id), "frame": target.frame}
        armed = await self._call(
            "upload_arm",
            {
                **place,
                "name": file.name,
                "content": base64.b64encode(file.content).decode(),
            },
        )
        window = armed.get("window") if isinstance(armed, Mapping) else None
        try:
            await self._call("input_close_choosers_on_press", place)
            await self.click(
                tab_id, target=target, mark_visible_input=mark_visible_input
            )
            await self._await_answer({**place, "window": window})
        finally:
            with contextlib.suppress(Exception):
                await self._call("input_keep_choosers", place)
            with contextlib.suppress(Exception):
                await self._call("upload_disarm", place)
        self._activity.take_unanswered_file_chooser(tab_id)

    async def _await_answer(self, place: Mapping[str, object]) -> None:
        loop = asyncio.get_running_loop()
        begun = loop.time()
        chooser_by = begun + engine_timeout_ms(FILE_CHOOSER_WAIT_MS) / 1000
        answer_by = begun + engine_timeout_ms(ANSWER_WAIT_MS) / 1000
        while True:
            state = await self._call("upload_answered", place)
            if state == "answered":
                return
            now = loop.time()
            if state != "taken" and (state != "waiting" or now >= chooser_by):
                raise invalid_target(NO_FILE_CHOOSER_DETAIL)
            if now >= answer_by:
                raise DeadlineExpired
            await asyncio.sleep(ANSWER_POLL_SECONDS)
