from __future__ import annotations

import sys
from typing import Final

from .cli import render_help

SKILL_NAME: Final[str] = "live-web"
SKILL_DESCRIPTION: Final[str] = (
    "Use to browse the live web as the user, including searching, reading pages, "
    "using sites the user is logged in to, and filling forms."
)
GUIDANCE: Final[str] = (
    "live-web drives a real browser that runs in the background with the user's "
    "logins. Your commands get their own tabs, separate from other agents. "
    "To look something up, run search then fetch the best results together; "
    "open a page only to interact with it. "
    "Element actions take refs such as @e1 from read, snapshot, or find output."
)


def render_skill() -> str:
    return (
        f"---\nname: {SKILL_NAME}\ndescription: {SKILL_DESCRIPTION}\n---\n\n"
        f"# Live web\n\n{GUIDANCE}\n\n```text\n{render_help()}```\n"
    )


def main() -> None:
    sys.stdout.write(render_skill())


if __name__ == "__main__":
    main()
