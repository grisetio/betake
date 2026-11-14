from __future__ import annotations

import os
import sys
from pathlib import Path

from betake import installation
from betake.handoff_notice import HandoffNotice

LINK_FILE_ENV = "VIEWBENCH_LINK_FILE"


class LinkFile:
    def __init__(self, path: Path) -> None:
        self._path = path

    async def __call__(self, notice: HandoffNotice) -> None:
        temporary = self._path.with_suffix(".tmp")
        descriptor = os.open(
            temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600
        )
        with os.fdopen(descriptor, "w") as link:
            os.fchmod(link.fileno(), 0o600)
            link.write(notice.url)
        temporary.replace(self._path)


def main() -> int:
    link = Path(os.environ[LINK_FILE_ENV])
    installation.desktop_handoff_notifier = lambda: LinkFile(link)
    return installation.serve_installation_from_environment()


if __name__ == "__main__":
    sys.exit(main())
