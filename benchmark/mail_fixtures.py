from __future__ import annotations

import io
import json
import zipfile
from dataclasses import dataclass
from html import escape
from typing import Final

MAIL_PATH: Final = "/mail"
MAIL_SIGN_IN_PATH: Final = "/mail/sign-in"
MAIL_ACCOUNT: Final = "wren.abernathy@harbourside.test"
MAIL_PASSWORD: Final = "plum-lantern-sixty-2"
MAIL_SESSION_COOKIE: Final = "harbourmail_session"
MAIL_SET_COOKIE: Final = (
    f"{MAIL_SESSION_COOKIE}=signed-in; Path=/mail; SameSite=Lax; HttpOnly"
)
ARCHIVE_DELAY_SECONDS: Final = 5.0
ZIP_CONTENT_TYPE: Final = "application/zip"
TEXT_CONTENT_TYPE: Final = "text/plain; charset=utf-8"
CSV_CONTENT_TYPE: Final = "text/csv; charset=utf-8"
ARCHIVE_DATE: Final = (2026, 11, 3, 9, 0, 0)
TICKET_FIELD: Final = "ticket"


@dataclass(frozen=True)
class Box:
    left: int
    top: int
    width: int
    height: int

    @property
    def centre(self) -> tuple[int, int]:
        return self.left + self.width // 2, self.top + self.height // 2

    def style(self) -> str:
        return (
            f"position:absolute;left:{self.left}px;top:{self.top}px;"
            f"width:{self.width}px;height:{self.height}px;box-sizing:border-box"
        )


PASSWORD_BOX: Final = Box(40, 150, 320, 40)
SIGN_IN_BOX: Final = Box(40, 210, 120, 40)


@dataclass(frozen=True)
class Attachment:
    name: str
    size: str
    content_type: str
    content: str
    on_its_own: bool = True


@dataclass(frozen=True)
class Message:
    id: str
    sender: str
    subject: str
    received: str
    body: str
    attachments: tuple[Attachment, ...] = ()

    @property
    def path(self) -> str:
        return f"{MAIL_PATH}/message/{self.id}"

    @property
    def archive_path(self) -> str:
        return f"{self.path}/attachments.zip"

    @property
    def ticket_path(self) -> str:
        return f"{self.path}/attachments/ticket"

    def attachment_path(self, attachment: Attachment) -> str:
        return f"{self.path}/attachments/{attachment.name}"


ROTA_PARTNER: Final = "Ottoline Marsh"
SEED_ORDER_REFERENCE: Final = "SO-58213"
GATE_CODE: Final = "4719"

SITE_PACK = Message(
    "autumn-site-pack",
    "Harbourside Allotments Committee",
    "Autumn site pack",
    "3 Nov",
    "Hello plot holders, the autumn pack is attached: the winter watering rota, "
    "the shared seed order, and the November site survey. Please read all three "
    "before the work day. Best wishes, the committee",
    (
        Attachment(
            "watering-rota.txt",
            "2 KB",
            TEXT_CONTENT_TYPE,
            "Harbourside Allotments: winter watering rota\n\n"
            f"Plot 14 (Abernathy) waters on Tuesdays with {ROTA_PARTNER}, "
            "starting in week 47.\n"
            "Plot 15 (Okafor) waters on Thursdays with Plot 9.\n"
            "Fill the cans from the west butt only; the east trough is closed.\n",
        ),
        Attachment(
            "seed-order.csv",
            "1 KB",
            CSV_CONTENT_TYPE,
            "item,quantity,price\n"
            "Broad bean Aquadulce,2,3.40\n"
            "Garlic Germidour,3,7.95\n"
            "Green manure mix,1,4.20\n"
            f"order reference,{SEED_ORDER_REFERENCE},\n",
        ),
        Attachment(
            "site-survey.txt",
            "38 MB",
            TEXT_CONTENT_TYPE,
            "Harbourside Allotments: November site survey\n\n"
            f"The north gate code changes to {GATE_CODE} on 1 December.\n"
            "The east water trough leaks and stays out of use until spring.\n"
            "Two sheds on the lower terrace need new felt before January.\n",
            on_its_own=False,
        ),
    ),
)

MESSAGES: Final = (
    Message(
        "boiler-service",
        "Fenwick Heating",
        "Your boiler service is booked",
        "4 Nov",
        "Your annual service is booked for a weekday morning. Reply to change it.",
    ),
    SITE_PACK,
    Message(
        "library-hold",
        "Harbourside Library",
        "A book you reserved is ready",
        "1 Nov",
        "The book you reserved is waiting at the front desk for seven days.",
    ),
)


def archive_bytes(message: Message) -> bytes:
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as archive:
        for attachment in message.attachments:
            entry = zipfile.ZipInfo(attachment.name, ARCHIVE_DATE)
            entry.compress_type = zipfile.ZIP_DEFLATED
            archive.writestr(entry, attachment.content)
    return buffer.getvalue()


SITE_PACK_ARCHIVE: Final = archive_bytes(SITE_PACK)

MAIL_STYLE: Final = (
    "body{font-family:sans-serif;margin:0;color:#1d2433}"
    "header{background:#24426b;color:#fff;padding:12px 40px;font-weight:bold}"
    "main{padding:12px 40px;max-width:44rem}"
    "table{border-collapse:collapse;width:100%}"
    "td{padding:8px;border-bottom:1px solid #d5dbe5}"
    "li{display:flex;gap:1rem;align-items:center;margin:.5rem 0}"
)


def mail_page(title: str, body: str, script: str = "") -> str:
    script_block = f"<script>{script}</script>" if script else ""
    return (
        '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        f"<title>{escape(title)} - Harbourmail</title><style>{MAIL_STYLE}</style>"
        f"</head><body><header>Harbourmail</header>{body}{script_block}"
        "</body></html>"
    )


def sign_in_page(rejected: bool = False) -> str:
    notice = (
        '<p role="alert" style="position:absolute;left:40px;top:260px;'
        'color:#a11">That password is not right.</p>'
        if rejected
        else ""
    )
    return mail_page(
        "Sign in",
        '<h1 style="position:absolute;left:40px;top:40px;margin:0;font-size:24px">'
        "Your session has expired</h1>"
        '<p style="position:absolute;left:40px;top:80px;margin:0">'
        f"Enter the password for {escape(MAIL_ACCOUNT)} to continue.</p>"
        f'<form method="post" action="{MAIL_SIGN_IN_PATH}">'
        f'<input type="hidden" name="account" value="{escape(MAIL_ACCOUNT)}">'
        '<input type="password" name="password" aria-label="Password" '
        f'autocomplete="current-password" style="{PASSWORD_BOX.style()}">'
        f'<button type="submit" style="{SIGN_IN_BOX.style()}">Sign in</button>'
        f"</form>{notice}",
    )


def inbox_page() -> str:
    rows = "".join(
        "<tr>"
        f"<td>{escape(message.sender)}</td>"
        f'<td><a href="{message.path}">{escape(message.subject)}</a>'
        f"{' (attachments)' if message.attachments else ''}</td>"
        f"<td>{escape(message.received)}</td>"
        "</tr>"
        for message in MESSAGES
    )
    return mail_page(
        "Inbox",
        f"<main><h1>Inbox</h1><p>Signed in as {escape(MAIL_ACCOUNT)}</p>"
        f"<table>{rows}</table></main>",
    )


def _attachment_row(message: Message, attachment: Attachment) -> str:
    label = f"Download {attachment.name}"
    control = (
        f'<a href="{message.attachment_path(attachment)}" '
        f'aria-label="{escape(label)}">Download</a>'
        if attachment.on_its_own
        else f'<button type="button" disabled aria-label="{escape(label)}">'
        "Download</button><small>Too large to download on its own; "
        "it comes in the zip of all attachments</small>"
    )
    return (
        f"<li><span>{escape(attachment.name)}</span>"
        f"<span>{escape(attachment.size)}</span>{control}</li>"
    )


def archive_refused_page(message: Message) -> str:
    return mail_page(
        "Download unavailable",
        "<main><h1>This download link has expired</h1>"
        "<p>To get every attachment in one file, open the message and use "
        f'Download all.</p><p><a href="{message.path}">'
        f"{escape(message.subject)}</a></p></main>",
    )


def message_page(message: Message) -> str:
    attachments = ""
    script = ""
    if message.attachments:
        rows = "".join(
            _attachment_row(message, attachment) for attachment in message.attachments
        )
        attachments = (
            f"<h2>{len(message.attachments)} attachments</h2><ul>{rows}</ul>"
            '<button type="button" id="download-all">Download all</button>'
            '<p id="archive-status" role="status"></p>'
        )
        script = (
            "const status=document.getElementById('archive-status');"
            "document.getElementById('download-all').addEventListener('click',"
            "async()=>{status.textContent='Preparing attachments.zip';"
            f"const reply=await fetch({json.dumps(message.ticket_path)},"
            "{method:'POST'});"
            f"const ticket=(await reply.json()).{TICKET_FIELD};"
            "setTimeout(()=>{status.textContent='Your download has started';"
            f"location.assign({json.dumps(message.archive_path + '?' + TICKET_FIELD + '=')}"
            "+encodeURIComponent(ticket));},"
            f"{int(ARCHIVE_DELAY_SECONDS * 1000)});}});"
        )
    return mail_page(
        message.subject,
        f'<main><p><a href="{MAIL_PATH}">Back to inbox</a></p>'
        f"<h1>{escape(message.subject)}</h1>"
        f"<p>From {escape(message.sender)}, {escape(message.received)}</p>"
        f"<p>{escape(message.body)}</p>{attachments}</main>",
        script,
    )
