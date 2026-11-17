from __future__ import annotations

import mimetypes
from typing import Final
from urllib.parse import unquote, urlsplit

from .downloads import DOWNLOAD_MAX_BYTES, download_name, download_type
from .driver import DriverShownFile, ShownDocumentState
from .protocol import ProtocolError
from .protocol.errors import NOT_FOUND, OBSERVATION_FAILED
from .reference import command_invocation

DOCUMENT_PAGE_TYPES: Final = frozenset({"text/html", "application/xhtml+xml"})
DOCUMENT_FALLBACK_STEM: Final = "document"
DOCUMENT_KIND: Final = "document"
VIEWER_DETAIL: Final = (
    "the tab shows a PDF in the browser's viewer; use {}, {} or {}".format(
        *(
            command_invocation(operation)
            for operation in ("page.read", "page.look", "page.save")
        )
    )
)


class ViewerShown(ProtocolError):
    def __init__(self) -> None:
        super().__init__(OBSERVATION_FAILED, VIEWER_DETAIL)


def is_page_type(declared: object) -> bool:
    if not isinstance(declared, str):
        return False
    return declared.split(";", 1)[0].strip().lower() in DOCUMENT_PAGE_TYPES


def document_file(url: str, file_name: str, declared: str | None) -> tuple[str, str]:
    stem = file_name or unquote(urlsplit(url).path.rsplit("/", 1)[-1])
    name = download_name(stem or DOCUMENT_FALLBACK_STEM)
    media_type = download_type(declared, name)
    extension = mimetypes.guess_extension(media_type, strict=False)
    if "." in name or extension is None:
        return name, media_type
    return download_name(name + extension), media_type


def shown_file_entry(shown: DriverShownFile) -> dict[str, object]:
    name, media_type = document_file(shown.url, shown.file_name, shown.media_type)
    entry: dict[str, object] = {"name": name, "type": media_type}
    if shown.size is not None:
        entry["size"] = shown.size
    return entry


def unsaved_document(state: ShownDocumentState) -> ProtocolError:
    detail = {
        ShownDocumentState.WEB_PAGE: (
            "the tab shows a web page; save without a ref keeps a file the tab "
            "shows, such as a PDF, and save @REF keeps an image, SVG, background "
            "image, video poster, or canvas"
        ),
        ShownDocumentState.LOADING: (
            "the tab is still receiving the file it shows; run save again once "
            "it has loaded"
        ),
        ShownDocumentState.TOO_LARGE: (
            "the file the tab shows is larger than "
            f"{DOWNLOAD_MAX_BYTES // (1024 * 1024)} MiB, so it was not kept"
        ),
    }.get(
        state,
        "the tab did not keep the bytes of the file it shows, and betake does "
        "not fetch them with another client; open its address again to load it "
        "in the tab, then save",
    )
    return ProtocolError(NOT_FOUND, detail)
