from __future__ import annotations

import json
from collections.abc import Mapping
from pathlib import Path

from benchmark.switch.trace import load_moment

Load = Mapping[str, str | None]


class JournalUnreadable(RuntimeError):
    pass


def committed_loads(path: Path) -> list[Load]:
    try:
        data = path.read_bytes()
    except FileNotFoundError:
        return []
    except OSError as error:
        raise JournalUnreadable(f"the load file is unreadable: {error}") from error
    loads: list[Load] = []
    for line in data.split(b"\n")[:-1]:
        try:
            record = json.loads(line)
            site, at = record["site"], int(record["at"])
        except (ValueError, KeyError, TypeError) as error:
            raise JournalUnreadable(f"the load file is torn: {error}") from error
        loads.append(
            {
                "site": site if isinstance(site, str) else None,
                "page_class": None,
                "vendor": None,
                "challenge_outcome": None,
                "at": load_moment(at),
            }
        )
    return loads
