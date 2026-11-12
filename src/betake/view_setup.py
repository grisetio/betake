from __future__ import annotations

import subprocess
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from typing import Final, TextIO, cast

from .session import SESSION_ENVIRONMENT_VARIABLE
from .view_passkeys import (
    TAILNET_HELPER_ENV,
    TAILNET_STATE_ENV,
    SetupOperation,
    confirmation_proof,
    new_secret,
    registration_code,
    verifier_of,
)
from .webauthn import b64url_decode

NOT_INTERACTIVE: Final = (
    "setup runs only when a person types at a terminal: "
    "stdin and stdout must both be terminals"
)
HARNESS_SESSION: Final = f"setup refuses to run inside an agent session: {SESSION_ENVIRONMENT_VARIABLE} is set"
POLL_SECONDS: Final = 1.0

Send = Callable[[SetupOperation, Mapping[str, object]], Mapping[str, object]]


class SetupFailed(Exception):
    pass


@dataclass(frozen=True)
class SetupCall:
    operation: str
    arguments: Mapping[str, object]
    debug: bool = False


def interactive_refusal(
    stdin_tty: bool, stdout_tty: bool, environ: Mapping[str, str]
) -> str | None:
    if environ.get(SESSION_ENVIRONMENT_VARIABLE):
        return HARNESS_SESSION
    if not (stdin_tty and stdout_tty):
        return NOT_INTERACTIVE
    return None


def tailnet_helper(environ: Mapping[str, str]) -> tuple[str, str] | None:
    helper = environ.get(TAILNET_HELPER_ENV)
    state = environ.get(TAILNET_STATE_ENV)
    if not helper or not state:
        return None
    return helper, state


def run_tailnet_setup(
    helper: str, state: str, run: Callable[[list[str]], int] | None = None
) -> int:
    command = [helper, "setup", "-state", state]
    if run is None:
        return subprocess.run(command, check=False).returncode
    return run(command)


@dataclass
class Terminal:
    read: Callable[[], str]
    out: TextIO
    sleep: Callable[[float], None] = time.sleep
    clock: Callable[[], float] = time.monotonic
    secrets: Callable[[], str] = field(default=new_secret)

    def say(self, text: str) -> None:
        self.out.write(text + "\n")
        self.out.flush()

    def ask(self, prompt: str, default: str = "") -> str:
        suffix = f" [{default}]" if default else ""
        self.out.write(f"{prompt}{suffix}: ")
        self.out.flush()
        answer = self.read().strip()
        return answer or default

    def agree(self, prompt: str) -> bool:
        return self.ask(f"{prompt} (yes/no)").lower() in ("y", "yes")


def register(tty: Terminal, send: Send) -> None:
    secret = tty.secrets()
    verifier = verifier_of(secret)
    opened = send(SetupOperation.OPEN, {"verifier": verifier})
    expires = cast("int", opened["expires_seconds"])
    tty.say(
        f"Open this link in this Mac's browser within {expires // 60} minutes. "
        "It works once:"
    )
    tty.say(f"  {opened['origin']}/register/{secret}")
    deadline = tty.clock() + expires
    status: Mapping[str, object] = {}
    while tty.clock() < deadline:
        status = send(SetupOperation.STATUS, {"verifier": verifier})
        if status.get("state") != "waiting":
            break
        tty.sleep(POLL_SECONDS)
    state = status.get("state")
    if state != "submitted":
        tty.say(
            "The passkey was not accepted. Run setup again for a new link."
            if state == "refused"
            else "The link expired. Run setup again for a new link."
        )
        return
    credential_id = b64url_decode(status["credential_id"])
    code = registration_code(secret, credential_id)
    if not tty.agree(f"Does the page show the code {code}?"):
        send(SetupOperation.CONFIRM, {"verifier": verifier, "proof": None, "label": ""})
        tty.say("Nothing was stored.")
        return
    label = tty.ask("Label for this passkey", cast("str", status.get("label", "")))
    send(
        SetupOperation.CONFIRM,
        {
            "verifier": verifier,
            "proof": confirmation_proof(secret, credential_id),
            "label": label,
        },
    )
    tty.say(f"Stored {label!r}.")


def listed(tty: Terminal, send: Send) -> list[Mapping[str, object]]:
    passkeys = cast(
        "list[Mapping[str, object]]", send(SetupOperation.LIST, {})["passkeys"]
    )
    if not passkeys:
        tty.say("No passkey is registered for the local view.")
    for number, entry in enumerate(passkeys, 1):
        tty.say(
            f"{number}. {entry['label']} ({entry['provider']}, added {entry['added']})"
        )
    return passkeys


def remove(tty: Terminal, send: Send) -> None:
    passkeys = listed(tty, send)
    if not passkeys:
        return
    answer = tty.ask("Number to remove")
    if not answer.isdigit() or not 1 <= int(answer) <= len(passkeys):
        tty.say("No passkey has that number.")
        return
    entry = passkeys[int(answer) - 1]
    if not tty.agree(f"Remove {entry['label']!r}? It stops opening the view at once."):
        return
    send(SetupOperation.REMOVE, {"id": entry["id"]})
    tty.say(f"Removed {entry['label']!r}.")


def run_local_setup(tty: Terminal, send: Send) -> int:
    actions: dict[str, Callable[[Terminal, Send], object]] = {
        "1": register,
        "2": listed,
        "3": remove,
    }
    while True:
        tty.say("")
        tty.say("Devices that may open the local live view:")
        tty.say("  1. Register this Mac's browser")
        tty.say("  2. List passkeys")
        tty.say("  3. Remove a passkey")
        tty.say("  4. Done")
        try:
            choice = tty.ask("Choose", "4")
        except EOFError:
            return 0
        if choice == "4":
            return 0
        action = actions.get(choice)
        if action is None:
            tty.say("Choose 1, 2, 3 or 4.")
            continue
        try:
            action(tty, send)
        except SetupFailed as error:
            tty.say(f"live-web: {error}")
        except EOFError:
            return 0
