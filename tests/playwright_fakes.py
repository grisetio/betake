from __future__ import annotations

_MODULE = "playwright._impl._errors"

PlaywrightError = type("Error", (Exception,), {"__module__": _MODULE})
PlaywrightTimeoutError = type(
    "TimeoutError", (PlaywrightError,), {"__module__": _MODULE}
)
PlaywrightTargetClosedError = type(
    "TargetClosedError", (PlaywrightError,), {"__module__": _MODULE}
)
