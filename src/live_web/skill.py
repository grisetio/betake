from __future__ import annotations

import sys
from typing import Final

from .cli import render_help

SKILL_NAME: Final[str] = "live-web"
SKILL_DESCRIPTION: Final[str] = (
    "Use to search the internet, read pages, and act on sites that need the user's accounts."
)
GUIDANCE: Final[str] = (
    "live-web is a real browser in the background, signed in to the user's "
    "accounts. Other agents cannot see your tabs.\n\n"
    "To look something up, search, then fetch the best results together in one "
    "call. Open a page only to act on it.\n\n"
    "Use --private to see what a signed-out visitor sees, or to keep a site "
    "away from the user's accounts; private tabs share their own cookie jar, "
    "emptied when the last closes. Private is not anonymous: sites "
    "still see the user's "
    "address and device and can link the visit to them.\n\n"
    "read shows the page as text with refs such as @e1 on its links, buttons, "
    "and form controls; pass a ref to any element command. Element actions report "
    "what they changed, so read again only for content you have not seen.\n\n"
    "When meaning is visual, such as canvases, charts, colours, layout, or "
    "controls without names, run look first and view the image it saves. "
    "When an exact number matters and the "
    "image does not show it, run data: charts and configurators often draw "
    "from JSON. Skip data when the image already answered. "
    "To keep or inspect a picture itself, save its ref.\n\n"
    "live-web dismisses cookie banners and clears routine bot checks itself. "
    "Each page load can still trip them, so get what you need from a page you "
    "already fetched, with another --find, before loading more from that site. "
    "Never retry a site that blocked or challenged you before it reopens.\n\n"
    "A request decides the steps it implies; take them without asking. Never "
    "answer a puzzle meant to prove a person is there, even when asked. When "
    "it, a sign-in, or a code sent to the user needs the person, do all you "
    "can around it, then run handoff once, unasked and unannounced, even after "
    "they stopped one: its alert lets them decline. Give a REASON naming all "
    "that is left for them, such as a password they choose. They can click, "
    "type, and paste, but not use passkeys or browser pop-ups. Then read again "
    "and finish."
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
