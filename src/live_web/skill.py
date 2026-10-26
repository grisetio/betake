from __future__ import annotations

import sys
from typing import Final

from .cli import render_help

SKILL_NAME: Final[str] = "live-web"
SKILL_DESCRIPTION: Final[str] = (
    "Use whenever a task needs the live web, such as looking something up, "
    "checking current facts, prices, news, or docs, reading a link, or doing "
    "anything on a site or in an account the user is logged in to, like "
    "checking orders, filling forms, or sending messages. Also use when another "
    "web tool is blocked, hits a login wall, or cannot render the page."
)
GUIDANCE: Final[str] = (
    "live-web is a real browser running in the background, signed in to the "
    "user's accounts. Your tabs are your own; other agents cannot see or use "
    "them.\n\n"
    "To look something up, search, then fetch the best results together in one "
    "call. Open a page only to act on it.\n\n"
    "read shows the page as text with refs such as @e1 on its links, buttons, "
    "and form controls; pass a ref to any element command. Element actions report "
    "what they changed, so read again only for content you have not seen.\n\n"
    "live-web dismisses cookie banners and clears routine bot checks itself. "
    "When a command fails or warns, it says why and what to run next. Never "
    "retry a site that blocked or challenged you before it reopens, and tell "
    "the user when a check needs a human."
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
