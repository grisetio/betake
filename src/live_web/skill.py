from __future__ import annotations

import sys
from typing import Final

from .cli import render_help

SKILL_NAME: Final[str] = "live-web"
SKILL_DESCRIPTION: Final[str] = (
    "Use to search the internet, read pages, and act on sites that need the user's accounts."
)
GUIDANCE: Final[str] = (
    "live-web is a real browser running in the background, signed in to the "
    "user's accounts. Your tabs are your own; other agents cannot see or use "
    "them.\n\n"
    "To look something up, search, then fetch the best results together in one "
    "call. Open a page only to act on it.\n\n"
    "Use --private to see what a signed-out visitor sees, or to keep a site "
    "away from the user's accounts. A private tab shares no cookies, storage, "
    "or sign-ins with the user's accounts or other sessions. Your private tabs "
    "share one jar, emptied when the last one closes. Private is not anonymous: sites still see the user's "
    "address and device and can link the visit to them.\n\n"
    "read shows the page as text with refs such as @e1 on its links, buttons, "
    "and form controls; pass a ref to any element command. Element actions report "
    "what they changed, so read again only for content you have not seen.\n\n"
    "When meaning is visual, such as canvases, charts, colours, layout, or "
    "controls without names, run look first and view the image it saves; the "
    "refs it lists work like read's. When an exact number matters and the "
    "image does not show it, run data: charts and configurators often draw "
    "from JSON the page received. Skip data when the image already answered. "
    "To keep or inspect a picture itself, save its ref: you get the original "
    "file, not a screenshot.\n\n"
    "Points are pixels of the latest look's image, as each look says. To read "
    "or hit small detail, look --region with a box in plain-look pixels and "
    "point in the enlarged image; regions need no plain look between them. "
    "To line something up, as on sliders or croppers, drag --hold, check, "
    "correct with drag --by, then drag --release. To choose which gap, slot "
    "or tile a part fits, match the part and look again at close scores. "
    "Calibrate a control that may not move one to one with drag --measure. "
    "To click sample symbols in order, look --region "
    "over them and the picture, then match --loose a snug box per sample; to "
    "turn a round part to fit its surroundings, orient it in a plain look. "
    "help COMMAND says more.\n\n"
    "live-web dismisses cookie banners and clears routine bot checks itself. "
    "Each page load can still trip them, so get what you need from a page you "
    "already fetched, with another --find, before loading more from that site. "
    "When a command fails or warns, it says why and what to run next. Never "
    "retry a site that blocked or challenged you before it reopens.\n\n"
    "When a sign-in, a code sent to the user, or a check needs a person, run "
    "handoff: the user drives the tab from their browser, then hands it back. "
    "They can click, type, and paste, but not use passkeys or browser pop-ups. "
    "Read again after."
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
