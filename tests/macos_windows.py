from __future__ import annotations

import ctypes
import ctypes.util
import sys
from dataclasses import dataclass
from typing import Final

_ON_SCREEN_ONLY: Final = 1 << 0
_EXCLUDE_DESKTOP_ELEMENTS: Final = 1 << 4
_UTF8: Final = 0x08000100
_SINT64: Final = 4
_TEXT_LIMIT: Final = 1024


@dataclass(frozen=True)
class OnScreenWindow:
    owner: str
    pid: int
    layer: int
    window_id: int


def _framework(name: str) -> ctypes.CDLL:
    path = ctypes.util.find_library(name)
    if path is None:
        raise OSError(f"the {name} framework was not found")
    return ctypes.CDLL(path)


def on_screen_windows() -> tuple[OnScreenWindow, ...]:
    if sys.platform != "darwin":
        return ()
    graphics = _framework("CoreGraphics")
    foundation = _framework("CoreFoundation")
    pointer = ctypes.c_void_p
    graphics.CGWindowListCopyWindowInfo.restype = pointer
    graphics.CGWindowListCopyWindowInfo.argtypes = [ctypes.c_uint32, ctypes.c_uint32]
    foundation.CFArrayGetCount.restype = ctypes.c_long
    foundation.CFArrayGetCount.argtypes = [pointer]
    foundation.CFArrayGetValueAtIndex.restype = pointer
    foundation.CFArrayGetValueAtIndex.argtypes = [pointer, ctypes.c_long]
    foundation.CFDictionaryGetValue.restype = pointer
    foundation.CFDictionaryGetValue.argtypes = [pointer, pointer]
    foundation.CFStringGetCString.restype = ctypes.c_bool
    foundation.CFStringGetCString.argtypes = [
        pointer,
        ctypes.c_char_p,
        ctypes.c_long,
        ctypes.c_uint32,
    ]
    foundation.CFNumberGetValue.restype = ctypes.c_bool
    foundation.CFNumberGetValue.argtypes = [pointer, ctypes.c_int, pointer]
    foundation.CFRelease.argtypes = [pointer]

    def key(name: str) -> int | None:
        return pointer.in_dll(graphics, name).value

    owner_key = key("kCGWindowOwnerName")
    pid_key = key("kCGWindowOwnerPID")
    layer_key = key("kCGWindowLayer")
    number_key = key("kCGWindowNumber")

    def text(entry: int | None, field: int | None) -> str:
        value = foundation.CFDictionaryGetValue(entry, field)
        if not value:
            return ""
        buffer = ctypes.create_string_buffer(_TEXT_LIMIT)
        if not foundation.CFStringGetCString(value, buffer, _TEXT_LIMIT, _UTF8):
            return ""
        return buffer.value.decode()

    def number(entry: int | None, field: int | None) -> int:
        value = foundation.CFDictionaryGetValue(entry, field)
        result = ctypes.c_int64()
        if not value or not foundation.CFNumberGetValue(
            value, _SINT64, ctypes.byref(result)
        ):
            return -1
        return result.value

    windows = graphics.CGWindowListCopyWindowInfo(
        _ON_SCREEN_ONLY | _EXCLUDE_DESKTOP_ELEMENTS, 0
    )
    if not windows:
        return ()
    try:
        entries = (
            foundation.CFArrayGetValueAtIndex(windows, index)
            for index in range(foundation.CFArrayGetCount(windows))
        )
        return tuple(
            OnScreenWindow(
                owner=text(entry, owner_key),
                pid=number(entry, pid_key),
                layer=number(entry, layer_key),
                window_id=number(entry, number_key),
            )
            for entry in entries
        )
    finally:
        foundation.CFRelease(windows)
