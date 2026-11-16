from __future__ import annotations

import threading
import time

from benchmark.handoff_viewer import ScriptedViewer, StreamedFrame


class ViewerReader:
    def __init__(self, viewer: ScriptedViewer) -> None:
        self.viewer = viewer
        self.frames: list[float] = []
        self.thread = threading.Thread(target=self._read, daemon=True)
        self.thread.start()

    def _read(self) -> None:
        try:
            while True:
                received = self.viewer.receive()
                if received is None:
                    return
                if isinstance(received, StreamedFrame):
                    self.frames.append(time.monotonic())
        except (ConnectionError, OSError):
            return

    def wait_frame(self, timeout: float) -> float | None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.frames:
                return self.frames[0]
            time.sleep(0.01)
        return None
