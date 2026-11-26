from __future__ import annotations

import json
import sys
from collections.abc import Mapping
from pathlib import Path
from typing import TypedDict

from benchmark.binaries import BROKER_NAME, CLI_NAME, Binaries

RECORD_ENV = "FAKE_BETAKE_RECORD"
LAUNCH_FILE = "launch.json"
ISSUED_FILE = "issued.jsonl"
REPLIES_FILE = "replies.json"
QUEUE_US = 1000
EXECUTION_STEP_US = 1000
JOURNAL = (
    "Path(os.environ['BETAKE_DATA_DIR']) / 'journal' / 'operational-journal.sqlite3'"
)
PYTHON = Path(sys.executable).resolve()
BROKER = f"""#!{PYTHON}
import json, os, signal, socket, sqlite3
from pathlib import Path

journal_path = {JOURNAL}
journal_path.parent.mkdir(parents=True, exist_ok=True)
journal = sqlite3.connect(journal_path)
journal.execute(
    "CREATE TABLE journal_events (sequence INTEGER PRIMARY KEY AUTOINCREMENT,"
    " event_type TEXT, queue_duration_us INTEGER, execution_duration_us INTEGER)"
)
journal.commit()
journal.close()
launch = {{
    name: value for name, value in os.environ.items() if name.startswith("BETAKE_")
}}
files = {{
    name: json.loads(Path(launch[name]).read_text())
    for name in ("BETAKE_MACHINE_IDENTITY", "BETAKE_FIREFOX_PREFS")
    if name in launch
}}
(Path(os.environ["{RECORD_ENV}"]) / "{LAUNCH_FILE}").write_text(
    json.dumps({{"variables": launch, "files": files}})
)
listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
listener.bind(os.environ["BETAKE_SOCKET_PATH"])
listener.listen()
signal.pause()
"""
CLI = f"""#!{PYTHON}
import json, os, sqlite3, sys
from pathlib import Path

record = Path(os.environ["{RECORD_ENV}"])
argv = sys.argv[1:]
with (record / "{ISSUED_FILE}").open("a") as issued:
    issued.write(
        json.dumps({{"argv": argv, "session": os.environ.get("BETAKE_SESSION")}}) + "\\n"
    )
count = len((record / "{ISSUED_FILE}").read_text().splitlines())
journal = sqlite3.connect({JOURNAL})
journal.execute(
    "INSERT INTO journal_events (event_type, queue_duration_us,"
    " execution_duration_us) VALUES ('request.terminal', {QUEUE_US}, ?)",
    (count * {EXECUTION_STEP_US},),
)
journal.commit()
replies = json.loads((record / "{REPLIES_FILE}").read_text())
reply = replies.get(argv[0], {{"status": "succeeded", "result": {{}}}})
print(json.dumps(reply))
sys.exit(0 if reply["status"] == "succeeded" else 1)
"""


class Issued(TypedDict):
    argv: list[str]
    session: str | None


def span_ms(issued: int) -> float:
    return (QUEUE_US + issued * EXECUTION_STEP_US) / 1000


def write_fake_binaries(
    directory: Path, replies: Mapping[str, Mapping[str, object]]
) -> Binaries:
    (directory / REPLIES_FILE).write_text(json.dumps(replies))
    chosen = Binaries(directory / CLI_NAME, directory / BROKER_NAME)
    for path, script in ((chosen.cli, CLI), (chosen.broker, BROKER)):
        path.write_text(script)
        path.chmod(0o755)
    return chosen


def issued(directory: Path) -> list[Issued]:
    return [
        json.loads(line) for line in (directory / ISSUED_FILE).read_text().splitlines()
    ]


def launched(directory: Path) -> dict[str, dict[str, object]]:
    return json.loads((directory / LAUNCH_FILE).read_text())
